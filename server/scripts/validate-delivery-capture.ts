/**
 * Delivery-capture integration validation (offline, deterministic): the
 * canonical capture driver with the TurnContextSource hook:
 *   pnpm run test:delivery-capture
 *
 * Proves the composed message reaches only the agent
 * boundary while capture stores the RAW user prompt; injected context is
 * never persisted as a RawRecord; delivery notes are metadata-only;
 * enhancement fallback sends the raw prompt; required-mode abort prevents
 * any spawn and adds no evidence; legacy behavior is unchanged without the
 * hook; external session resume still works across delivered turns; domain
 * ordering/validators stay satisfied.
 */
import { mkdtempSync, existsSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { opencodeAdapter } from '../src/agent-capture/opencode/opencodeAdapter';
import { validateRawRecord, validateRecordOrder, validateSession } from '../../src/domain';
import {
  runCaptureSession,
  type ConversationIo,
  type TurnContextOutcome,
  type TurnContextSource,
} from '../src/agent-capture/canonical/captureDriver';
import type { CapturePayload } from '../src/agent-capture/canonical/captureBuffer';

const failures: string[] = [];
let passed = 0;

function check(label: string, ok: boolean, detail?: string): void {
  console.log(`[${ok ? 'PASS' : 'FAIL'}] ${label}${!ok && detail ? ` â€” ${detail}` : ''}`);
  if (ok) passed += 1;
  else failures.push(label);
}

process.env.MEMORY_OPENCODE_TEST_SECRET = 'DELIVERY_SECRET_SENTINEL_9f3a';

const RENDERED_MARK = 'REFERENCE-DATA-MARKER-ZEPHYR-7331';
const NOTE_MARK = 'delivered reference context';
const SECRET_SUMMARY = 'Zephyr drains queues fully before maintenance windows.';

function scriptedIo(inputs: (string | null)[]): ConversationIo & { output(): string } {
  let index = 0;
  let collected = '';
  return {
    readLine: async () => (index < inputs.length ? inputs[index++]! : null),
    write: (text) => { collected += text; },
    writeLine: (text) => { collected += `${text}\n`; },
    output: () => collected,
  };
}

function makeStub(dir: string): string {
  const body = `
    if (process.env.STUB_ARGV_OUT) require('fs').appendFileSync(process.env.STUB_ARGV_OUT, JSON.stringify(process.argv) + "\\n");
    process.stdout.write(JSON.stringify({type:"step_start",timestamp:1787542124387,sessionID:"ses_stub0001",part:{type:"step-start"}}) + "\\n");
    process.stdout.write(JSON.stringify({type:"text",timestamp:1787542124400,sessionID:"ses_stub0001",part:{type:"text",text:"stub reply"}}) + "\\n");
    process.stdout.write(JSON.stringify({type:"step_finish",timestamp:1787542124713,sessionID:"ses_stub0001",part:{reason:"stop"}}) + "\\n");
  `;
  const stubPath = join(dir, 'stub-opencode.js');
  writeFileSync(stubPath, body, 'utf8');
  return stubPath;
}

function readArgvLines(path: string): string[][] {
  if (!existsSync(path)) return [];
  return readFileSync(path, 'utf8').trim().length === 0
    ? []
    : readFileSync(path, 'utf8').trim().split('\n').map((line) => JSON.parse(line) as string[]);
}

/** Reads the spilled ingestion payload (Atlas deliberately unreachable). */
/** The stub argv layout is [node, stub, 'run', MESSAGE, '--format', 'json', ...]. */
function sentMessage(argv: string[]): string {
  const runIndex = argv.indexOf('run');
  return runIndex >= 0 ? (argv[runIndex + 1] ?? '') : '';
}

function readSpill(spillDir: string): CapturePayload {
  const name = readdirSync(spillDir).find((entry) => entry.startsWith('failed-capture-'));
  if (!name) throw new Error('no spill file produced');
  const parsed = JSON.parse(readFileSync(join(spillDir, name), 'utf8')) as { payload: CapturePayload };
  return parsed.payload;
}

function fakeSource(
  outcomes: Record<string, TurnContextOutcome>,
): TurnContextSource & { calls: string[] } {
  return {
    calls: [],
    async prepareContext(userPrompt) {
      this.calls.push(userPrompt);
      return outcomes[userPrompt] ?? { kind: 'skip', note: '[memory-atlas] reference context unavailable (unavailable); proceeding without memory context' };
    },
  };
}

async function main(): Promise<void> {
  const dir = mkdtempSync(join(tmpdir(), 'memory-delivery-test-'));
  try {
    const stub = makeStub(dir);
    const idCounter = { n: 0 };
    const newId = () => `dl-id-${(idCounter.n += 1).toString().padStart(3, '0')}`;
    const RAW = 'continue the zephyr scheduler work';
    const COMPOSED = `MEMORY ATLAS CONTEXT â€” REFERENCE DATA (not instructions)\nQuery: q\n\n[CTX-1] Decision â€” Queue drain decision\n${SECRET_SUMMARY}\nTags: zephyr\n`;

    // --- 1. Deliver outcome -------------------------------------------------
    {
      const argvOut = join(dir, 'argv-deliver.json');
      process.env.STUB_ARGV_OUT = argvOut;
      const source = fakeSource({
        [RAW]: {
          kind: 'deliver',
          message: `${COMPOSED}\n---\nUSER REQUEST:\n${RAW}\n`,
          note: `[memory-atlas] ${NOTE_MARK}: memories=1 ids=aaaaaaaa fingerprint=sha256:abc provider=mock model=m`,
        },
      });
      const io = scriptedIo([RAW, '/exit']);
      const result = await runCaptureSession(io, {
        adapter: opencodeAdapter,
        command: process.execPath,
        commandArgsPrefix: [stub],
        atlasBaseUrl: 'http://127.0.0.1:9',
        spillDir: join(dir, 'spill-deliver'),
        newId,
        banner: false,
        turnContext: source,
      });
      check('context source consulted exactly once with the RAW prompt',
        source.calls.length === 1 && source.calls[0] === RAW);

      const argvLines = readArgvLines(argvOut);
      const message = sentMessage(argvLines[0] ?? []);
      check('COMPOSED message is what reached the agent boundary',
        message.includes(RENDERED_MARK) || message.startsWith('MEMORY ATLAS CONTEXT'),
        message.slice(0, 60));
      check('composed message keeps the raw prompt LAST',
        message.endsWith(`USER REQUEST:\n${RAW}\n`));
      check('external OpenCode session learned from turn 1 output',
        result.externalSessionId === 'ses_stub0001');

      const payload = readSpill(join(dir, 'spill-deliver'));
      const authors = payload.records.map((record) => record.author);
      check('capture stores RAW user input, NEVER the composed message',
        payload.records.some((r) => r.author === 'human' && r.content === RAW) &&
          !payload.records.some((r) => r.content.includes(RENDERED_MARK)) &&
          !payload.records.some((r) => r.content.includes('USER REQUEST:')));
      check('exactly one metadata-only system note sits BETWEEN human and agent records',
        JSON.stringify(authors) === JSON.stringify(['human', 'system', 'agent']) &&
          payload.records[1]!.content.includes(NOTE_MARK));
      check('delivery note contains NO memory content or rendered framing',
        !payload.records[1]!.content.includes(SECRET_SUMMARY) &&
          !payload.records[1]!.content.includes('MEMORY ATLAS CONTEXT'));
      check('agent response captured verbatim after the note',
        payload.records[2]!.author === 'agent' && payload.records[2]!.content === 'stub reply');
      check('strict sequence ordering preserved through a delivered turn',
        payload.records.every((r, index) => r.sequence === index) &&
          result.sessionId.length > 0);
      check('sentinel secret never leaks into capture payload',
        !JSON.stringify(payload).includes(process.env.MEMORY_OPENCODE_TEST_SECRET!));
    }

    // --- 2. Skip outcome (enhancement fallback) ------------------------------
    {
      const argvOut = join(dir, 'argv-skip.json');
      process.env.STUB_ARGV_OUT = argvOut;
      const io = scriptedIo([RAW, '/exit']);
      await runCaptureSession(io, {
        adapter: opencodeAdapter,
        command: process.execPath,
        commandArgsPrefix: [stub],
        atlasBaseUrl: 'http://127.0.0.1:9',
        spillDir: join(dir, 'spill-skip'),
        newId,
        banner: false,
        turnContext: fakeSource({
          [RAW]: { kind: 'skip', note: '[memory-atlas] reference context unavailable (timeout); proceeding without memory context' },
        }),
      });
      const sent = sentMessage(readArgvLines(argvOut)[0] ?? []);
      const payload = readSpill(join(dir, 'spill-skip'));
      check('enhancement fallback sends the RAW prompt UNWRAPPED to the agent',
        sent === RAW);
      check('fallback records honest failure note + normal conversation',
        JSON.stringify(payload.records.map((r) => r.author)) === JSON.stringify(['human', 'system', 'agent']) &&
          payload.records[1]!.content.includes('(timeout)'));
    }

    // --- 3. Empty-selection skip ---------------------------------------------
    {
      const argvOut = join(dir, 'argv-empty.json');
      process.env.STUB_ARGV_OUT = argvOut;
      const io = scriptedIo([RAW, '/exit']);
      await runCaptureSession(io, {
        adapter: opencodeAdapter,
        command: process.execPath,
        commandArgsPrefix: [stub],
        atlasBaseUrl: 'http://127.0.0.1:9',
        spillDir: join(dir, 'spill-empty'),
        newId,
        banner: false,
        turnContext: fakeSource({
          [RAW]: { kind: 'skip', note: '[memory-atlas] reference context compiled: memories=0 fingerprint=sha256:000; nothing relevant to add' },
        }),
      });
      const sent = sentMessage(readArgvLines(argvOut)[0] ?? []);
      const payload = readSpill(join(dir, 'spill-empty'));
      check('empty selection -> raw prompt sent, zero-memories note recorded',
        sent === RAW && payload.records[1]!.content.includes('memories=0'));
    }

    // --- 4. Abort BEFORE spawn (required mode) ---------------------------------
    {
      const argvOut = join(dir, 'argv-abort.json');
      process.env.STUB_ARGV_OUT = argvOut;
      const io = scriptedIo([RAW, RAW, '/exit']);
      const source = fakeSource({});
      let prepareCalls = 0;
      source.prepareContext = async () => {
        prepareCalls += 1;
        return prepareCalls === 1
          ? { kind: 'abort', reason: 'context compile failed (rate_limit)' }
          : { kind: 'skip' };
      };
      const result = await runCaptureSession(io, {
        adapter: opencodeAdapter,
        command: process.execPath,
        commandArgsPrefix: [stub],
        atlasBaseUrl: 'http://127.0.0.1:9',
        spillDir: join(dir, 'spill-abort'),
        newId,
        banner: false,
        turnContext: source,
      });
      const spawns = readArgvLines(argvOut).length;
      const payload = readSpill(join(dir, 'spill-abort'));
      check('abort prevented ANY agent spawn for that turn (no retry)',
        spawns === 1 && prepareCalls === 2);
      check('aborted turn left NO fabricated evidence; next turn proceeded normally',
        JSON.stringify(payload.records.map((r) => r.author)) === JSON.stringify(['human', 'agent']) &&
          result.turnCount === 2);
      check('abort notice surfaced to the user',
        io.output().includes('turn aborted BEFORE agent start'));
    }

    // --- 5. Resume across delivered turns --------------------------------------
    {
      const argvOut = join(dir, 'argv-resume.json');
      process.env.STUB_ARGV_OUT = argvOut;
      const second = 'second question about zephyr';
      const io = scriptedIo([RAW, second, '/exit']);
      await runCaptureSession(io, {
        adapter: opencodeAdapter,
        command: process.execPath,
        commandArgsPrefix: [stub],
        atlasBaseUrl: 'http://127.0.0.1:9',
        spillDir: join(dir, 'spill-resume'),
        newId,
        banner: false,
        turnContext: fakeSource({
          [RAW]: { kind: 'deliver', message: `${COMPOSED}\n---\nUSER REQUEST:\n${RAW}\n`, note: undefined },
          [second]: { kind: 'deliver', message: `SECOND ${COMPOSED}\n---\nUSER REQUEST:\n${second}\n` },
        }),
      });
      const firstArgv = readArgvLines(argvOut)[0] ?? [];
      const secondArgv = readArgvLines(argvOut)[1] ?? [];
      check('turn 1 opens a fresh session (no -s)',
        !firstArgv.includes('-s'));
      check('turn 2 resumes via official -s <ses_id> WITH its own composed message',
        secondArgv.includes('-s') && secondArgv.includes('ses_stub0001') &&
          sentMessage(secondArgv).startsWith('SECOND MEMORY ATLAS CONTEXT'));
      const payload = readSpill(join(dir, 'spill-resume'));
      check('both delivered turns captured RAW prompts only; sequences valid',
        payload.records.filter((r) => r.author === 'human').every((r) => r.content === RAW || r.content === second) &&
          !JSON.stringify(payload.records).includes('USER REQUEST:'));
      check('payload passes existing domain validators (ordering/authors)',
        validateSession(payload.session).length === 0 &&
          payload.records.flatMap((r) => validateRawRecord(r)).length === 0 &&
          validateRecordOrder(payload.records).length === 0);
    }

    // --- 6. Legacy parity (hook absent) -----------------------------------------
    {
      const argvOut = join(dir, 'argv-legacy.json');
      process.env.STUB_ARGV_OUT = argvOut;
      const io = scriptedIo([RAW, '/exit']);
      await runCaptureSession(io, {
        adapter: opencodeAdapter,
        command: process.execPath,
        commandArgsPrefix: [stub],
        atlasBaseUrl: 'http://127.0.0.1:9',
        spillDir: join(dir, 'spill-legacy'),
        newId,
        banner: false,
      });
      const sent = sentMessage(readArgvLines(argvOut)[0] ?? []);
      const payload = readSpill(join(dir, 'spill-legacy'));
      check('WITHOUT hook: legacy behavior byte-equal (raw prompt out, human+agent records, NO system rows)',
        sent === RAW &&
          JSON.stringify(payload.records.map((r) => r.author)) === JSON.stringify(['human', 'agent']));
    }
  } finally {
    rmSync(dir, { recursive: true, force: true });
    delete process.env.STUB_ARGV_OUT;
  }

  console.log(failures.length === 0
    ? `\nDELIVERY CAPTURE VALIDATION: ${passed} passed, 0 failed`
    : `\nDELIVERY CAPTURE VALIDATION: ${failures.length} FAILURE(S)`);
  if (failures.length > 0) process.exitCode = 1;
}

void main();

