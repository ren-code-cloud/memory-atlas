/**
 * Canonical and OpenCode capture unit tests. No live services:
 *   pnpm run test:agent-capture
 *
 * Covers the AGENT-AGNOSTIC contract: canonical events -> CaptureBuffer ->
 * existing domain validators, plus the OpenCode adapter (official
 * `opencode run --format json` event format, verified against 1.18.21).
 */
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { OpencodeStreamParser } from '../src/agent-capture/opencode/opencodeStream';
import { opencodeAdapter } from '../src/agent-capture/opencode/opencodeAdapter';
import { runCaptureSession, type ConversationIo } from '../src/agent-capture/canonical/captureDriver';

const failures: string[] = [];
let passed = 0;

function check(label: string, ok: boolean, detail?: string): void {
  console.log(`[${ok ? 'PASS' : 'FAIL'}] ${label}${!ok && detail ? ` — ${detail}` : ''}`);
  if (ok) passed += 1;
  else failures.push(label);
}

const SECRET_SENTINEL = 'OPENCODE_SECRET_SENTINEL_DO_NOT_LEAK_7c1a';
process.env.MEMORY_OPENCODE_TEST_SECRET = SECRET_SENTINEL;

const OPENCODE_STUB_LINES = [
  '{"type":"step_start","timestamp":1787542124387,"sessionID":"ses_stub0001","part":{"type":"step-start"}}',
  '{"type":"text","timestamp":1787542124400,"sessionID":"ses_stub0001","part":{"type":"text","text":"opencode stub reply"}}',
  '{"type":"step_finish","timestamp":1787542124713,"sessionID":"ses_stub0001","part":{"reason":"stop","tokens":{"total":10}}}',
];

function makeStub(dir: string, name: string, behavior: 'ok' | 'fail' | 'no_finish'): string {
  const body = `
    if (process.env.STUB_ARGV_OUT) require('fs').appendFileSync(process.env.STUB_ARGV_OUT, JSON.stringify(process.argv) + "\\n");
    ${behavior === 'ok'
      ? `process.stdout.write(${JSON.stringify(OPENCODE_STUB_LINES.join('\n'))} + "\\n");`
      : behavior === 'fail'
        ? 'process.stderr.write("simulated opencode crash\\n"); process.exit(3);'
        : `process.stdout.write(${JSON.stringify(OPENCODE_STUB_LINES.slice(0, 2).join('\n'))} + "\\n");`}
  `;
  const stubPath = join(dir, `${name}.js`);
  writeFileSync(stubPath, body, 'utf8');
  return stubPath;
}

function scriptedIo(inputs: (string | null)[]): ConversationIo & { output(): string } {
  let index = 0;
  let collected = '';
  return {
    readLine: async () => (index < inputs.length ? inputs[index++]! : null),
    write: (text) => {
      collected += text;
    },
    writeLine: (text) => {
      collected += `${text}\n`;
    },
    output: () => collected,
  };
}

async function main(): Promise<void> {
  const dir = mkdtempSync(join(tmpdir(), 'memory-opencode-test-'));
  const idCounter = { n: 0 };
  const newId = () => `oc-id-${(idCounter.n += 1).toString().padStart(3, '0')}`;

  try {
    // --- OpenCode parser -> canonical events -------------------------------
    const parser = new OpencodeStreamParser();
    const stepStart = parser.parseLine(OPENCODE_STUB_LINES[0]!);
    check('parser maps step_start sessionID to canonical session event',
      stepStart.length === 1 && stepStart[0]!.kind === 'session' &&
        stepStart[0]!.source === 'opencode' && stepStart[0]!.externalSessionId === 'ses_stub0001');

    const textEvent = parser.parseLine(OPENCODE_STUB_LINES[1]!);
    check('parser maps text part to canonical agent text with ISO timestamp',
      textEvent.length === 1 && textEvent[0]!.kind === 'text' && textEvent[0]!.author === 'agent' &&
        textEvent[0]!.content === 'opencode stub reply' &&
        textEvent[0]!.timestamp === new Date(1787542124400).toISOString());

    const finishEvents = parser.parseLine(OPENCODE_STUB_LINES[2]!);
    check('parser maps step_finish(reason=stop) to canonical turn_end(ok)',
      finishEvents.length === 1 && finishEvents[0]!.kind === 'turn_end' && finishEvents[0]!.ok);
    const okResult = parser.result();
    check('parser turn result is ok with external session id',
      okResult.ok && okResult.assistantText === 'opencode stub reply' &&
        okResult.externalSessionId === 'ses_stub0001');

    // Failure shapes.
    const noFinishParser = new OpencodeStreamParser();
    noFinishParser.parseLine(OPENCODE_STUB_LINES[0]!);
    noFinishParser.parseLine(OPENCODE_STUB_LINES[1]!);
    check('missing step_finish fails the turn honestly', !noFinishParser.result().ok);

    const abortParser = new OpencodeStreamParser();
    abortParser.parseLine(
      '{"type":"step_finish","timestamp":1,"sessionID":"ses_x","part":{"reason":"abort"}}',
    );
    check('non-stop finish reason fails the turn', !abortParser.result().ok);

    const errorParser = new OpencodeStreamParser();
    errorParser.parseLine('{"type":"error","error":"provider exploded"}');
    check('explicit error events fail the turn', !errorParser.result().ok &&
      errorParser.result().errorDetail === 'provider exploded');

    const garbageParser = new OpencodeStreamParser();
    check('parser tolerates garbage/unknown events without producing evidence',
      garbageParser.parseLine('<html>not json</html>').length === 0 &&
        garbageParser.parseLine('{"type":"tool","part":{"type":"tool"}}').length === 0);

    // --- Official interface arg forms --------------------------------------
    const firstArgs = opencodeAdapter.turnArgs('hello', { localSessionId: 'atlas-1', externalSessionId: null });
    check('first turn creates a fresh OpenCode session',
      JSON.stringify(firstArgs) === JSON.stringify(['run', 'hello', '--format', 'json']));
    const resumeArgs = opencodeAdapter.turnArgs('more', { localSessionId: 'atlas-1', externalSessionId: 'ses_abc' });
    check('later turns resume via official -s <ses_id>',
      JSON.stringify(resumeArgs) === JSON.stringify(['run', 'more', '--format', 'json', '-s', 'ses_abc']));
    check('adapter identity is opencode', opencodeAdapter.originTool === 'opencode' && opencodeAdapter.source === 'opencode');

    // --- Driver with stubbed OpenCode process ------------------------------
    const stubOk = makeStub(dir, 'stub-ok', 'ok');
    const argvOut = join(dir, 'argv.json');
    process.env.STUB_ARGV_OUT = argvOut;

    let turnCount = 0;
    const originalArgvWrite = async () => undefined;
    void originalArgvWrite;
    const io = scriptedIo(['first opencode question', 'second opencode question', '/exit']);
    const result = await runCaptureSession(io, {
      adapter: opencodeAdapter,
      command: process.execPath,
      commandArgsPrefix: [stubOk],
      atlasBaseUrl: 'http://127.0.0.1:9', // deliberately unreachable; spill proves payload
      spillDir: join(dir, 'spill'),
      newId,
    });

    check('driver captures multi-turn OpenCode conversation',
      result.turnCount === 4 && result.externalSessionId === 'ses_stub0001');
    check('streamed assistant text reached the user', io.output().includes('opencode stub reply'));

    const argvLines = readFileSync(argvOut, 'utf8').trim().split('\n').map((line) => JSON.parse(line) as string[]);
    check('first invocation created a session (no -s flag)',
      argvLines[0]!.includes('--format') && !argvLines[0]!.includes('-s'));
    check('second invocation resumed the OpenCode session via official -s <ses_id>',
      argvLines.length >= 2 && argvLines[1]!.includes('-s') &&
        argvLines[1]!.includes('ses_stub0001'));
    delete process.env.STUB_ARGV_OUT;

    const spillFile = join(dir, 'spill', `failed-capture-${result.sessionId}.json`);
    const spilled = JSON.parse(readFileSync(spillFile, 'utf8')) as {
      payload: {
        session: { originTool: string; kind: string; understandingStatus: string };
        records: { author: string; sequence: number; content: string; sessionId: string }[];
      };
    };
    check('OpenCode records preserve strict order + authors across turns',
      spilled.payload.records.map((r) => r.author).join(',') === 'human,agent,human,agent' &&
        spilled.payload.records.every((r, i) => r.sequence === i && r.sessionId === result.sessionId));
    check('user content preserved verbatim',
      spilled.payload.records[0]!.content === 'first opencode question' &&
        spilled.payload.records[2]!.content === 'second opencode question');
    check('assistant content preserved verbatim from real protocol shape',
      spilled.payload.records[1]!.content === 'opencode stub reply');
    check('session carries originTool=opencode and stays pending (no auto-extraction)',
      spilled.payload.session.originTool === 'opencode' &&
        spilled.payload.session.kind === 'chat' &&
        spilled.payload.session.understandingStatus === 'pending');
    check('Atlas unavailability did not break the conversation and spilled durably',
      !result.ingest!.ok && typeof result.ingest!.ok === 'boolean');

    // --- OpenCode failure -> NO fabricated assistant records ---------------
    const stubFail = makeStub(dir, 'stub-fail', 'fail');
    const failResult = await runCaptureSession(scriptedIo(['this will fail', '/exit']), {
      adapter: opencodeAdapter,
      command: process.execPath,
      commandArgsPrefix: [stubFail],
      atlasBaseUrl: 'http://127.0.0.1:9',
      spillDir: join(dir, 'spill'),
      newId: () => `f-${(idCounter.n += 1)}`,
    });
    const failPayload = JSON.parse(readFileSync(
      join(dir, 'spill', `failed-capture-${failResult.sessionId}.json`), 'utf8',
    )) as { payload: { records: { author: string; content: string }[] } };
    check('opencode failure produces human + system evidence, never an agent record',
      failPayload.payload.records.map((r) => r.author).join(',') === 'human,system' &&
        failPayload.payload.records[1].content.includes('No assistant response was produced'));

    // --- No-finish stream also refuses to fabricate ------------------------
    const stubNoFinish = makeStub(dir, 'stub-nofinish', 'no_finish');
    const noFinishResult = await runCaptureSession(scriptedIo(['silent crash', '/exit']), {
      adapter: opencodeAdapter,
      command: process.execPath,
      commandArgsPrefix: [stubNoFinish],
      atlasBaseUrl: 'http://127.0.0.1:9',
      spillDir: join(dir, 'spill'),
      newId: () => `nf-${(idCounter.n += 1)}`,
    });
    const nfPayload = JSON.parse(readFileSync(
      join(dir, 'spill', `failed-capture-${noFinishResult.sessionId}.json`), 'utf8',
    )) as { payload: { records: { author: string }[] } };
    check('truncated stream (no step_finish) never becomes an agent record',
      nfPayload.payload.records.map((r) => r.author).join(',') === 'human,system');

    // --- Credential protection --------------------------------------------
    process.env.STUB_ARGV_OUT = argvOut;
    const secretResult = await runCaptureSession(scriptedIo(['secret probe', '/exit']), {
      adapter: opencodeAdapter,
      command: process.execPath,
      commandArgsPrefix: [stubOk],
      atlasBaseUrl: 'http://127.0.0.1:9',
      spillDir: join(dir, 'spill'),
      newId: () => `s-${(idCounter.n += 1)}`,
    });
    delete process.env.STUB_ARGV_OUT;
    const driverArgvLines = readFileSync(argvOut, 'utf8').trim().split('\n')
      .map((line) => JSON.parse(line) as string[]);
    const secretSpill = readFileSync(
      join(dir, 'spill', `failed-capture-${secretResult.sessionId}.json`), 'utf8',
    );
    check('driver leaks neither argv secrets nor env secrets into capture',
      !driverArgvLines.flat().some((arg) => arg.includes(SECRET_SENTINEL)) &&
        !secretSpill.includes(SECRET_SENTINEL));
    void turnCount;
  } finally {
    delete process.env.MEMORY_OPENCODE_TEST_SECRET;
    rmSync(dir, { recursive: true, force: true });
  }

  console.log(`\nagent-capture validation: ${passed} passed, ${failures.length} failed`);
  if (failures.length > 0) {
    console.log(failures.map((label) => `  FAIL ${label}`).join('\n'));
    process.exit(1);
  }
}

void main();
