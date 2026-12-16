/**
 * Grok capture unit tests. No live services required:
 *   pnpm run test:grok-capture
 *
 * Covers: grok stream parsing -> canonical events, official arg forms,
 * record ordering/session association, Memory Atlas unavailability (with
 * spill), Grok CLI failure (no fabricated assistant records), and credential
 * protection (no secret material in child argv or captured payloads).
 */
import { createServer } from 'node:http';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { GrokStreamParser } from '../src/agent-capture/grok/grokStream';
import { grokAdapter } from '../src/agent-capture/grok/grokAdapter';
import { CaptureBuffer } from '../src/agent-capture/canonical/captureBuffer';
import { runCaptureSession, type ConversationIo } from '../src/agent-capture/canonical/captureDriver';

const failures: string[] = [];
let passed = 0;

function check(label: string, ok: boolean, detail?: string): void {
  console.log(`[${ok ? 'PASS' : 'FAIL'}] ${label}${!ok && detail ? ` — ${detail}` : ''}`);
  if (ok) passed += 1;
  else failures.push(label);
}

const SECRET_SENTINEL = 'XAI_SECRET_SENTINEL_DO_NOT_LEAK_9f2c';
process.env.MEMORY_GROK_TEST_SECRET = SECRET_SENTINEL;

const GROK_STUB_LINES = [
  '{"type":"system","subtype":"init","session_id":"stub-session"}',
  '{"type":"assistant","message":{"content":[{"type":"thinking","thinking":"hm"},{"type":"text","text":"stub reply"}]}}',
  '{"type":"result","subtype":"success","is_error":false,"result":"stub reply"}',
];

function makeStub(dir: string, name: string, behavior: 'ok' | 'fail'): string {
  const body = `
    if (process.env.STUB_ARGV_OUT) require('fs').writeFileSync(process.env.STUB_ARGV_OUT, JSON.stringify(process.argv));
    ${behavior === 'ok'
      ? `process.stdout.write(${JSON.stringify(GROK_STUB_LINES.join('\n'))} + "\\n");`
      : 'process.stderr.write("simulated grok crash\\n"); process.exit(3);'}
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

async function listenOnZero(server: ReturnType<typeof createServer>): Promise<number> {
  return new Promise((resolve) => {
    server.listen(0, '127.0.0.1', () => resolve((server.address() as { port: number }).port));
  });
}

async function main(): Promise<void> {
  const dir = mkdtempSync(join(tmpdir(), 'memory-grok-test-'));
  const idCounter = { n: 0 };
  const newId = () => `test-id-${(idCounter.n += 1).toString().padStart(3, '0')}`;

  try {
    // --- Stream parser -> canonical events ---------------------------------
    const parser = new GrokStreamParser();
    const initEvents = parser.parseLine(
      '{"type":"system","subtype":"init","session_id":"abc-123","apiKeySource":"oauth"}',
    );
    check('parser maps init to canonical session event',
      initEvents.length === 1 && initEvents[0]!.kind === 'session' &&
        initEvents[0]!.source === 'grok' && initEvents[0]!.externalSessionId === 'abc-123');

    const textEvents = parser.parseLine(
      '{"type":"assistant","message":{"content":[{"type":"thinking","thinking":"x"},{"type":"text","text":"hello world"}]}}',
    );
    check('parser maps assistant text to canonical agent text event',
      textEvents.length === 1 && textEvents[0]!.kind === 'text' &&
        textEvents[0]!.author === 'agent' && textEvents[0]!.content === 'hello world');

    const okEvents = parser.parseLine(
      '{"type":"result","subtype":"success","is_error":false,"result":"BANANA"}',
    );
    check('parser maps successful result to canonical turn_end(ok)',
      okEvents.length === 1 && okEvents[0]!.kind === 'turn_end' && okEvents[0]!.ok &&
        okEvents[0]!.resultText === 'BANANA');
    const okResult = parser.result();
    check('parser turn result is ok with session + text',
      okResult.ok && okResult.assistantText === 'hello world' && okResult.externalSessionId === 'abc-123');

    const errParser = new GrokStreamParser();
    errParser.parseLine('{"type":"system","session_id":"s2"}');
    errParser.parseLine('{"type":"result","subtype":"error_max_turns","is_error":true}');
    check('parser flags error results as failed turns', !errParser.result().ok);

    const garbageParser = new GrokStreamParser();
    check('parser tolerates garbage/unknown events without producing evidence',
      garbageParser.parseLine('not json at all').length === 0 &&
        garbageParser.parseLine('{"type":"user","message":{"content":[]}}').length === 0);

    // --- Official interface arg forms --------------------------------------
    const startArgs = grokAdapter.turnArgs('hi', { localSessionId: 'sess-1', externalSessionId: null });
    const resumeArgs = grokAdapter.turnArgs('again', { localSessionId: 'sess-1', externalSessionId: 'sess-1' });
    check('first turn binds the Atlas session id via official -s form',
      JSON.stringify(startArgs) === JSON.stringify(['-s', 'sess-1', '-p', 'hi', '--output-format', 'streaming-messages-json']));
    check('later turns resume via official -r form',
      JSON.stringify(resumeArgs.slice(0, 3)) === JSON.stringify(['-r', 'sess-1', '-p']));
    check('adapter identity is grok-cli', grokAdapter.originTool === 'grok-cli' && grokAdapter.source === 'grok');

    // --- Driver with stubbed process + local Atlas stand-in ----------------
    const stubOk = makeStub(dir, 'stub-ok', 'ok');
    const argvOut = join(dir, 'argv.json');
    process.env.STUB_ARGV_OUT = argvOut;

    const receivedPayloads: string[] = [];
    const server = createServer((req, res) => {
      if (req.method === 'POST' && req.url === '/api/sessions') {
        const chunks: Buffer[] = [];
        req.on('data', (chunk: Buffer) => chunks.push(chunk));
        req.on('end', () => {
          receivedPayloads.push(Buffer.concat(chunks).toString('utf8'));
          res.writeHead(201, { 'content-type': 'application/json' });
          res.end('{}');
        });
        return;
      }
      res.writeHead(404);
      res.end();
    });
    const port = await listenOnZero(server);

    try {
      const io = scriptedIo(['hello grok', 'and again', '/exit']);
      const result = await runCaptureSession(io, {
        adapter: grokAdapter,
        command: process.execPath,
        commandArgsPrefix: [stubOk],
        atlasBaseUrl: `http://127.0.0.1:${port}`,
        newId,
      });
      check('driver captures multi-turn conversation and finalizes',
        result.ingest?.ok === true && result.turnCount === 4);
      const payload = JSON.parse(receivedPayloads[receivedPayloads.length - 1]!) as {
        session: { originTool: string; kind: string; understandingStatus: string };
        records: { author: string; sequence: number; content: string; sessionId: string }[];
      };
      check('records preserve strict order + authors across turns',
        payload.records.map((r) => r.author).join(',') === 'human,agent,human,agent' &&
          payload.records.every((r, i) => r.sequence === i && r.sessionId === result.sessionId));
      check('session carries originTool=grok-cli and stays pending (no auto-extraction)',
        payload.session.originTool === 'grok-cli' &&
          payload.session.kind === 'chat' && payload.session.understandingStatus === 'pending');

      const argv = JSON.parse(readFileSync(argvOut, 'utf8')) as string[];
      check('no credential material injected into child argv',
        !argv.some((arg) => arg.includes(SECRET_SENTINEL)) && !argv.some((arg) => arg.includes('.grok')),
        JSON.stringify(argv));
      delete process.env.STUB_ARGV_OUT;

      // --- Grok failure -> NO fabricated assistant records ------------------
      const stubFail = makeStub(dir, 'stub-fail', 'fail');
      const failResult = await runCaptureSession(scriptedIo(['this will fail', '/exit']), {
        adapter: grokAdapter,
        command: process.execPath,
        commandArgsPrefix: [stubFail],
        atlasBaseUrl: 'http://127.0.0.1:9',
        spillDir: join(dir, 'spill'),
        newId: () => `fid-${(idCounter.n += 1)}`,
      });
      const failPayload = JSON.parse(readFileSync(
        join(dir, 'spill', `failed-capture-${failResult.sessionId}.json`), 'utf8',
      )) as { payload: { records: { author: string; content: string }[] } };
      check('grok failure produces human + system evidence, never an agent record',
        failPayload.payload.records.map((r) => r.author).join(',') === 'human,system' &&
          failPayload.payload.records[1].content.includes('No assistant response was produced'));

      // --- Atlas unavailable -> durable spill, conversation unaffected ------
      const downIo = scriptedIo(['atlas down probe', '/exit']);
      const downResult = await runCaptureSession(downIo, {
        adapter: grokAdapter,
        command: process.execPath,
        commandArgsPrefix: [stubOk],
        atlasBaseUrl: 'http://127.0.0.1:9',
        spillDir: join(dir, 'spill'),
        newId: () => `did-${(idCounter.n += 1)}`,
      });
      check('Atlas unavailable -> capture fails WITHOUT breaking the conversation',
        !downResult.ingest!.ok && downIo.output().includes('stub reply'));

      // --- Credential protection at payload level ---------------------------
      process.env.STUB_ARGV_OUT = argvOut;
      const secretResult = await runCaptureSession(scriptedIo(['secret probe', '/exit']), {
        adapter: grokAdapter,
        command: process.execPath,
        commandArgsPrefix: [stubOk],
        atlasBaseUrl: 'http://127.0.0.1:9',
        spillDir: join(dir, 'spill'),
        newId: () => `sid-${(idCounter.n += 1)}`,
      });
      delete process.env.STUB_ARGV_OUT;
      const driverArgv = JSON.parse(readFileSync(argvOut, 'utf8')) as string[];
      const spillContents = readFileSync(
        join(dir, 'spill', `failed-capture-${secretResult.sessionId}.json`), 'utf8',
      );
      check('driver leaks neither argv secrets nor env secrets into capture',
        !driverArgv.some((arg) => arg.includes(SECRET_SENTINEL)) && !spillContents.includes(SECRET_SENTINEL));

      // --- Buffer-level ordering / domain gate -------------------------------
      const buffer = new CaptureBuffer('session-abc', '2026-08-24T10:00:00.000Z', 'grok-cli', newId);
      buffer.addTurn('human', 'first question', '2026-08-24T10:00:01.000Z');
      buffer.addTurn('agent', 'first answer', '2026-08-24T10:00:05.000Z');
      const bufferPayload = buffer.toIngestionPayload();
      check('buffer satisfies existing domain validators with strict sequences',
        buffer.validationViolations().length === 0 &&
          bufferPayload.records.map((r) => r.sequence).join(',') === '0,1' &&
          bufferPayload.records.every((r) => r.sessionId === 'session-abc'));
    } finally {
      server.close();
    }
  } finally {
    delete process.env.MEMORY_GROK_TEST_SECRET;
    rmSync(dir, { recursive: true, force: true });
  }

  console.log(`\ngrok-capture validation: ${passed} passed, ${failures.length} failed`);
  if (failures.length > 0) {
    console.log(failures.map((label) => `  FAIL ${label}`).join('\n'));
    process.exit(1);
  }
}

void main();
