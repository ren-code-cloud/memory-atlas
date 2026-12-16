/**
 * Integration validation: memory-grok capture against a real Memory Atlas
 * stack (live API + PostgreSQL), with the Grok process stubbed
 * for determinism:
 *   terminal 1: pnpm run db:up && pnpm run db:migrate && pnpm run api:start
 *   terminal 2: pnpm run test:grok-integration
 *
 * This proves the wrapper -> EXISTING POST /api/sessions -> PostgreSQL path
 * end-to-end, including the real CLI entrypoint (memoryGrok.ts as a child
 * process with scripted stdin). The REAL Grok CLI is exercised separately;
 * see the agent-capture investigation notes for real CLI evidence.
 */
import { spawnSync } from 'node:child_process';
import { existsSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { grokAdapter } from '../src/agent-capture/grok/grokAdapter';
import { runCaptureSession, type ConversationIo } from '../src/agent-capture/canonical/captureDriver';

const failures: string[] = [];
let passed = 0;

function check(label: string, ok: boolean, detail?: string): void {
  console.log(`[${ok ? 'PASS' : 'FAIL'}] ${label}${!ok && detail ? ` — ${detail}` : ''}`);
  if (ok) passed += 1;
  else failures.push(label);
}

const BASE = process.env.API_BASE ?? 'http://127.0.0.1:4310';
const SECRET_SENTINEL = 'INTEGRATION_SECRET_SENTINEL_4a7d';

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

/** Runs the actual `memory-grok` entrypoint as a child process (real UX path). */
function runMemoryGrokCli(inputs: string[], envGrokCommand: string, stubPath: string): { stdout: string; stderr: string; status: number | null } {
  const result = spawnSync(
    process.execPath,
    [join('node_modules', 'tsx', 'dist', 'cli.mjs'), join('server', 'src', 'agent-capture', 'grok', 'memoryGrok.ts')],
    {
      input: inputs.join('\n') + '\n',
      encoding: 'utf8',
      timeout: 120_000,
      env: {
        ...process.env,
        MEMORY_GROK_TEST_SECRET: SECRET_SENTINEL,
        // memoryGrok.ts parses GROK_COMMAND with double-quote support.
        GROK_COMMAND: `"${envGrokCommand}" ${stubPath}`,
        MEMORY_ATLAS_API_URL: BASE,
        MEMORY_GROK_SPILL_DIR: join(tmpdir(), `memory-grok-int-spill-${Date.now()}`),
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
  check('session metadata identifies originTool=grok-cli, kind=chat, pending understanding',
    fetched.body?.session?.originTool === 'grok-cli' &&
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

  const dir = mkdtempSync(join(tmpdir(), 'memory-grok-integration-'));
  try {
    const stubPath = join(dir, 'stub-grok.js');
    const lines = [
      '{"type":"system","subtype":"init","session_id":"integration-stub"}',
      '{"type":"assistant","message":{"content":[{"type":"text","text":"integration stub answer"}]}}',
      '{"type":"result","subtype":"success","is_error":false,"result":"integration stub answer"}',
    ];
    writeFileSync(
      stubPath,
      `process.stdout.write(${JSON.stringify(lines.join('\n'))} + "\\n");`,
      'utf8',
    );

    // Drive the REAL CLI entrypoint (tsx child) with scripted stdin, routing
    // grok through the stub interpreter via GROK_COMMAND="node <stub>".
    const cli = runMemoryGrokCli(
      ['What is Memory Atlas?', 'Second integration question', '/exit'],
      process.execPath,
      stubPath,
    );
    check('memory-grok CLI exits cleanly', cli.status === 0, cli.stderr.slice(0, 400));

    const savedMatch = /saved session ([0-9a-f-]{36})/.exec(cli.stdout);
    check('CLI reports successful save into Memory Atlas', savedMatch !== null, cli.stdout.slice(-400));
    if (!savedMatch) return;
    const sessionId = savedMatch[1]!;
    check('CLI save reports use UUIDv7 session ids', /^[0-9a-f]{8}-[0-9a-f]{4}-7[0-9a-f]{3}-/.test(sessionId));

    await verifyPersistedSession(sessionId);

    // Failure isolation at the live-stack level: Atlas DOWN during finalize
    // must not have broken the conversation (already finished above); here we
    // prove the driver completes and spills when the API is unreachable.
    const downIo: ConversationIo & { output(): string } = (() => {
      let collected = '';
      const inputs = ['hello while atlas is down', '/exit'];
      let index = 0;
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
    })();
    const downResult = await runCaptureSession(downIo, {
      adapter: grokAdapter,
      command: process.execPath,
      commandArgsPrefix: [stubPath],
      atlasBaseUrl: 'http://127.0.0.1:9',
      spillDir: join(dir, 'spill'),
    });
    check('conversation completes even when Memory Atlas is unreachable',
      downIo.output().includes('integration stub answer') && downResult.ingest !== null && !downResult.ingest.ok,
      `output=${downIo.output().slice(-200)} result=${JSON.stringify(downResult)}`);
    const spilledTo = downResult.ingest!.ok ? undefined : (downResult.ingest as { spilledTo?: string }).spilledTo;
    check('unreachable-Atlas capture spilled durably instead of being lost',
      typeof spilledTo === 'string' && existsSync(spilledTo));
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }

  console.log(`\ngrok-capture integration: ${passed} passed, ${failures.length} failed`);
  if (failures.length > 0) process.exit(1);
}

void main();
