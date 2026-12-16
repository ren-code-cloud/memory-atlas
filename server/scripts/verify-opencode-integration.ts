/**
 * Integration validation: memory-opencode capture against a real Memory Atlas
 * stack (live API + PostgreSQL), with the OpenCode process
 * STUBBED for determinism:
 *   terminal 1: pnpm run db:up && pnpm run db:migrate && pnpm run api:start
 *   terminal 2: pnpm run test:opencode-integration
 *
 * This proves the wrapper -> EXISTING POST /api/sessions -> PostgreSQL path
 * end-to-end, including the REAL memoryOpencode.ts entrypoint as a child
 * process with scripted stdin, routed through a stub that emits the OFFICIAL
 * `opencode run --format json` event shape (verified against the real CLI).
 * The REAL OpenCode CLI E2E is executed separately; see
 * the agent-capture investigation notes for real CLI evidence.
 */
import { spawnSync } from 'node:child_process';
import { existsSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { opencodeAdapter } from '../src/agent-capture/opencode/opencodeAdapter';
import { runCaptureSession, type ConversationIo } from '../src/agent-capture/canonical/captureDriver';

const failures: string[] = [];
let passed = 0;

function check(label: string, ok: boolean, detail?: string): void {
  console.log(`[${ok ? 'PASS' : 'FAIL'}] ${label}${!ok && detail ? ` — ${detail}` : ''}`);
  if (ok) passed += 1;
  else failures.push(label);
}

const BASE = process.env.API_BASE ?? 'http://127.0.0.1:4310';
const SECRET_SENTINEL = 'OPENCODE_INTEGRATION_SECRET_3b9e';

interface ApiResponse {
  status: number;
  body: any;
}

async function call(method: string, path: string, body?: unknown): Promise<ApiResponse> {
  const response = await fetch(`${BASE}${path}`, {
    method,
    headers: { 'content-type': 'application/json' },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  let responseBody: unknown = null;
  try {
    responseBody = await response.json();
  } catch {
    // no body
  }
  return { status: response.status, body: responseBody };
}

/** Runs the actual `memory-opencode` entrypoint as a child process (real UX path). */
function runMemoryOpencodeCli(inputs: string[], envOpencodeCommand: string): { stdout: string; stderr: string; status: number | null } {
  const result = spawnSync(
    process.execPath,
    [join('node_modules', 'tsx', 'dist', 'cli.mjs'), join('server', 'src', 'agent-capture', 'opencode', 'memoryOpencode.ts')],
    {
      input: inputs.join('\n') + '\n',
      encoding: 'utf8',
      timeout: 120_000,
      env: {
        ...process.env,
        MEMORY_OPENCODE_TEST_SECRET: SECRET_SENTINEL,
        // memoryOpencode.ts parses OPENCODE_COMMAND with double-quote support.
        OPENCODE_COMMAND: `"${process.execPath}" ${envOpencodeCommand}`,
        MEMORY_ATLAS_API_URL: BASE,
        MEMORY_OPENCODE_SPILL_DIR: join(tmpdir(), `memory-opencode-int-spill-${Date.now()}`),
      },
    },
  );
  return { stdout: result.stdout ?? '', stderr: result.stderr ?? '', status: result.status };
}

async function verifyPersistedSession(sessionId: string): Promise<void> {
  const fetched = await call('GET', `/api/sessions/${sessionId}`);
  check('session retrievable over existing API', fetched.status === 200);
  if (fetched.status !== 200) return;
  const records = fetched.body?.records ?? [];
  check('four ordered records persisted', records.length === 4 &&
    records.map((r: { sequence: number }) => r.sequence).join(',') === '0,1,2,3');
  check('authors alternate human/agent exactly as the conversation did',
    records.map((r: { author: string }) => r.author).join(',') === 'human,agent,human,agent');
  check('user turn content preserved verbatim',
    records[0]?.content === 'What is Memory Atlas?' && records[2]?.content === 'Second integration question');
  check('assistant content preserved verbatim',
    records[1]?.content === 'integration stub answer' && records[3]?.content === 'integration stub answer');
  check('session metadata identifies originTool=opencode, kind=chat, pending understanding',
    fetched.body?.session?.originTool === 'opencode' &&
      fetched.body?.session?.kind === 'chat' &&
      fetched.body?.session?.understandingStatus === 'pending');
  check('no secret material reached PostgreSQL',
    !JSON.stringify(fetched.body).includes(SECRET_SENTINEL));
  check('extraction was NOT auto-triggered by capture',
    fetched.body.session.understandingStatus === 'pending');
}

async function main(): Promise<void> {
  const health = await call('GET', '/health');
  check('live Memory Atlas stack is up', health.status === 200);
  if (health.status !== 200) {
    console.log('Start the stack first: pnpm run db:up && pnpm run db:migrate && pnpm run api:start');
    process.exit(1);
  }

  const dir = mkdtempSync(join(tmpdir(), 'memory-opencode-integration-'));
  try {
    const stubPath = join(dir, 'stub-opencode.js');
    writeFileSync(stubPath, `process.stdout.write(${JSON.stringify([
      '{"type":"step_start","timestamp":1787542124387,"sessionID":"ses_integrationstub","part":{"type":"step-start"}}',
      '{"type":"text","timestamp":1787542124400,"sessionID":"ses_integrationstub","part":{"type":"text","text":"integration stub answer"}}',
      '{"type":"step_finish","timestamp":1787542124713,"sessionID":"ses_integrationstub","part":{"reason":"stop"}}',
    ].join('\n'))} + "\\n");`, 'utf8');

    // Drive the REAL CLI entrypoint (tsx child) with scripted stdin, routing
    // opencode through the stub interpreter via OPENCODE_COMMAND.
    const cli = runMemoryOpencodeCli(
      ['What is Memory Atlas?', 'Second integration question', '/exit'],
      stubPath,
    );
    check('memory-opencode CLI exits cleanly', cli.status === 0, cli.stderr.slice(0, 400));

    const savedMatch = /saved session ([^\s]+)/.exec(cli.stdout);
    check('CLI reports successful save into Memory Atlas', savedMatch !== null, cli.stdout.slice(-400));
    if (!savedMatch) return;
    const sessionId = savedMatch[1]!;
    await verifyPersistedSession(sessionId);

    // Failure isolation at the live-stack level: Atlas DOWN during finalize
    // must not have broken the conversation (already finished above); here we
    // prove the driver completes and spills when the API is unreachable.
    let collected = '';
    let index = 0;
    const inputs = ['hello while atlas is down', '/exit'];
    const downIo: ConversationIo = {
      readLine: async () => (index < inputs.length ? inputs[index++]! : null),
      write: (text) => {
        collected += text;
      },
      writeLine: (text) => {
        collected += `${text}\n`;
      },
    };
    const downResult = await runCaptureSession(downIo, {
      adapter: opencodeAdapter,
      command: process.execPath,
      commandArgsPrefix: [stubPath],
      atlasBaseUrl: 'http://127.0.0.1:9',
      spillDir: join(dir, 'spill'),
    });
    check('conversation completes even when Memory Atlas is unreachable',
      collected.includes('integration stub answer') && downResult.turnCount === 2 &&
        downResult.ingest !== null && !downResult.ingest.ok,
      `collected=${JSON.stringify(collected.slice(-200))} result=${JSON.stringify({ ...downResult, ingest: downResult.ingest && { ...downResult.ingest, spilledTo: undefined } })}`);
    const spilledTo = downResult.ingest!.ok ? undefined : (downResult.ingest as { spilledTo?: string }).spilledTo;
    check('unreachable-Atlas capture spilled durably instead of being lost',
      typeof spilledTo === 'string' && existsSync(spilledTo));
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }

  console.log(`\nopencode-capture integration: ${passed} passed, ${failures.length} failed`);
  if (failures.length > 0) process.exit(1);
}

void main();
