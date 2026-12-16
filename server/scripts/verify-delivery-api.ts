/**
 * Live delivery validation: real Atlas stack and failure policy.
 *   terminal 1: pnpm run db:up && pnpm run db:migrate && pnpm run api:start
 *   terminal 2: pnpm run test:delivery-api
 *
 * Part 1 exercises the real compile endpoint and proves the delivery plan
 * consumes it faithfully (relevant ids delivered, inactive excluded,
 * budget respected, zero canonical writes).
 * Part 2 proves the failure matrix end-to-end: 502/504/429 provider faults,
 * malformed
 * responses, unreachable Atlas, and timeouts — each degrading per the
 * approved enhancement/required policy WITHOUT fabricating context.
 * Part 3 runs the REAL memory-deliver-opencode entrypoint as a child process
 * (OpenCode stubbed with the official event format) against the live stack
 * and verifies the persisted capture evidence.
 */
import { spawnSync } from 'node:child_process';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import type { Server } from 'node:http';
import type { AddressInfo } from 'node:net';
import { generateUuid7 } from '../src/infrastructure/uuid7';
import { createApiServer } from '../src/api/httpServer';
import { closePool, getConfig } from '../src/infrastructure/database/connection';
import {
  createMemoryEmbeddingRepository,
  createPostgresStore,
} from '../src/infrastructure/database/repositories';
import { MockExtractionProvider } from '../src/infrastructure/llm/mockProvider';
import {
  MockEmbeddingProvider,
  type MockEmbeddingMode,
} from '../src/infrastructure/llm/mockEmbeddingProvider';
import {
  buildUnavailableNote,
  fingerprintPackage,
  MAX_DELIVERED_PROMPT_CHARS,
  planDeliveredTurn,
} from '../src/application/services/contextDelivery';
import {
  createAtlasTurnContextSource,
  fetchCompilePackage,
} from '../src/agent-capture/opencode/atlasDeliverySource';
import type { ContextPackage } from '../src/application/ports';

const failures: string[] = [];
let passed = 0;

function check(label: string, ok: boolean, detail?: string): void {
  console.log(`[${ok ? 'PASS' : 'FAIL'}] ${label}${!ok && detail ? ` — ${detail}` : ''}`);
  if (ok) passed += 1;
  else failures.push(label);
}

const BASE = process.env.API_BASE ?? 'http://127.0.0.1:4310';
const FIXTURE_FACT = 'The Lantern renderer bakes lightmaps only during dusk windows.';

interface ApiResponse { status: number; body: any; }

async function call(base: string, method: string, path: string, body?: unknown): Promise<ApiResponse> {
  const response = await fetch(`${base}${path}`, {
    method,
    headers: { 'content-type': 'application/json' },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  let responseBody: unknown = null;
  try { responseBody = await response.json(); } catch { /* no body */ }
  return { status: response.status, body: responseBody };
}

function iso(offsetMinutes = 0): string {
  return new Date(Date.now() + offsetMinutes * 60_000).toISOString();
}

async function bootInProcess(embeddingMode: MockEmbeddingMode): Promise<{ server: Server; base: string }> {
  getConfig();
  const app = createApiServer(createPostgresStore(), new MockExtractionProvider(), {
    provider: new MockEmbeddingProvider(embeddingMode),
    repository: createMemoryEmbeddingRepository(),
  });
  const server = app.listen(0);
  await new Promise<void>((resolve) => server.once('listening', resolve));
  return { server, base: `http://127.0.0.1:${(server.address() as AddressInfo).port}` };
}

/** One-shot throwaway HTTP server with scripted status/body/delay. */
async function bootScripted(status: number, body: string, delayMs = 0): Promise<{ server: Server; base: string }> {
  const { createServer } = await import('node:http');
  const server = createServer((_req, res) => {
    setTimeout(() => {
      res.writeHead(status, { 'content-type': 'application/json' });
      res.end(body);
    }, delayMs);
  }).listen(0);
  await new Promise<void>((resolve) => server.once('listening', resolve));
  return { server, base: `http://127.0.0.1:${(server.address() as AddressInfo).port}` };
}

async function main(): Promise<void> {
  // ===========================================================================
  // Part 1 — live shared server: faithful consumption of the REAL compiler
  // ===========================================================================
  const health = await call(BASE, 'GET', '/health');
  check('live Atlas API reachable', health.status === 200);

  const projectId = generateUuid7();
  await call(BASE, 'POST', '/api/projects', {
    id: projectId, name: `Phase8 Delivery ${Date.now()}`, status: 'active',
    createdAt: iso(), updatedAt: iso(),
  });
  const sessionId = generateUuid7();
  const recordId = generateUuid7();
  await call(BASE, 'POST', '/api/sessions', {
    session: {
      id: sessionId, projectId, title: 'Phase 8 delivery fixture', kind: 'coding_agent',
      startedAt: iso(-5), understandingStatus: 'pending', originTool: 'phase8-delivery-test',
    },
    records: [{
      id: recordId, sessionId, sequence: 0, kind: 'message', author: 'human',
      content: FIXTURE_FACT, occurredAt: iso(-4),
    }],
  });
  const memoryId = generateUuid7();
  const archivedMemoryId = generateUuid7();

  async function approve(id: string, title: string): Promise<ApiResponse> {
    return call(BASE, 'POST', '/api/memories', {
      id, type: 'decision', scope: 'project', projectId, featureIds: [],
      title, content: FIXTURE_FACT, summary: FIXTURE_FACT,
       importance: 'high', confidence: 0.9, status: 'active', origin: 'human',
       tags: ['lantern', 'lightmaps'],
      sources: [{ id: generateUuid7(), kind: 'raw_record', role: 'primary', sessionId, recordId }],
      createdAt: iso(), updatedAt: iso(),
    });
  }
  check('fixture approval -> 201 (embed-on-approve hook)',
    (await approve(memoryId, 'Lantern dusk lightmap baking')).status === 201);
  check('second fixture approval -> 201',
    (await approve(archivedMemoryId, 'Lantern night skybox rule')).status === 201);

  // Archive the second memory: delivery must NEVER surface lifecycle-hidden knowledge.
  const archive = await call(BASE, 'POST', `/api/memories/${archivedMemoryId}/lifecycle`, {
    to: 'archived', actor: 'human',
  });
  check('fixture archival -> 200', archive.status === 200);

  const RAW_PROMPT = 'How does Lantern bake lightmaps?';
  const compile = await call(BASE, 'POST', '/api/context/compile', {
    query: RAW_PROMPT, projectId,
  });
  check('POST /api/context/compile -> 200 package', compile.status === 200 &&
    typeof compile.body?.rendered === 'string');
  const pkg = compile.body as ContextPackage;

  const planned = planDeliveredTurn({ userPrompt: RAW_PROMPT, contextPackage: pkg, mode: 'enhancement' });
  if (planned.kind !== 'deliver') {
    check('plan delivers against live package', false, JSON.stringify(planned));
    throw new Error('unreachable');
  }
  check('relevant ACTIVE memory reaches the delivery boundary (archived one NEVER does)',
    planned.plan.deliveredMemoryIds.includes(memoryId) &&
      !planned.plan.deliveredMemoryIds.includes(archivedMemoryId));
  check('composed artifact carries rendered verbatim with raw prompt last',
    planned.plan.message.startsWith(pkg.rendered) &&
      planned.plan.message.endsWith(`USER REQUEST:\n${RAW_PROMPT}\n`));
  check('fingerprint matches offline recomputation over the same package',
    planned.plan.fingerprint === fingerprintPackage(pkg));

  // Determinism across repeated live compiles feeding the planner.
  const replay = await call(BASE, 'POST', '/api/context/compile', { query: RAW_PROMPT, projectId });
  const replayPlan = planDeliveredTurn({ userPrompt: RAW_PROMPT, contextPackage: replay.body, mode: 'enhancement' });
  check('repeated live deliveries are byte-identical (message + fingerprint)',
    replayPlan.kind === 'deliver' &&
      replayPlan.plan.message === planned.plan.message &&
      replayPlan.plan.fingerprint === planned.plan.fingerprint);

  // Budget respected through composition.
  const tight = await call(BASE, 'POST', '/api/context/compile', { query: RAW_PROMPT, projectId, budgetChars: 600 });
  const tightPlan = planDeliveredTurn({ userPrompt: RAW_PROMPT, contextPackage: tight.body, mode: 'enhancement' });
  check('tight-budget package stays within budget AND transport ceiling',
    tight.status === 200 && tight.body.meta.usedChars <= 600 &&
      (tightPlan.kind !== 'deliver' || tightPlan.plan.message.length <= MAX_DELIVERED_PROMPT_CHARS));

  // Zero canonical writes while planning/composing deliveries.
  {
    const before = await call(BASE, 'GET', `/api/memories/${memoryId}`);
    for (let i = 0; i < 3; i += 1) {
      await call(BASE, 'POST', '/api/context/compile', { query: RAW_PROMPT, projectId });
      planDeliveredTurn({ userPrompt: RAW_PROMPT, contextPackage: pkg, mode: 'enhancement' });
    }
    const after = await call(BASE, 'GET', `/api/memories/${memoryId}`);
    check('delivery planning performs ZERO memory writes (updatedAt stable)',
      before.body?.updatedAt === after.body?.updatedAt && before.body?.status === after.body?.status);
  }

  // ===========================================================================
  // Part 2 — failure matrix (enhancement fallback vs required abort)
  // ===========================================================================
  for (const [mode, expectedStatus] of [
    ['provider_error', 502],
    ['timeout', 504],
    ['rate_limit', 429],
  ] as const) {
    const { server, base } = await bootInProcess(mode);
    try {
      const outcome = await fetchCompilePackage(base, 'anything at all', 10_000);
      check(`compile ${mode} -> HTTP ${expectedStatus} mapped to a closed failure kind`,
        outcome.kind === 'failed' &&
          outcome.reason === (expectedStatus === 502 ? 'unavailable' : expectedStatus === 504 ? 'timeout' : 'rate_limit'));
      const enhanced = planDeliveredTurn({ userPrompt: 'p', contextPackage: null, mode: 'enhancement' });
      check(`enhancement mode degrades safely on ${mode}`, enhanced.kind === 'proceed_without_context');
      const required = planDeliveredTurn({ userPrompt: 'p', contextPackage: null, mode: 'required' });
      check(`required mode aborts BEFORE agent start on ${mode}`, required.kind === 'abort');
    } finally {
      server.close();
    }
  }

  // Malformed JSON body with 200 -> malformed, never fabricated context.
  {
    const { server, base } = await bootScripted(200, '<html>not json</html>');
    try {
      const outcome = await fetchCompilePackage(base, 'q', 5_000);
      check('malformed 200 body -> malformed failure kind', outcome.kind === 'failed' && outcome.reason === 'malformed');
    } finally { server.close(); }
  }
  // Wrong-shape JSON with 200 -> malformed.
  {
    const { server, base } = await bootScripted(200, '{"hello":"world"}');
    try {
      const outcome = await fetchCompilePackage(base, 'q', 5_000);
      check('wrong-shape 200 body -> malformed failure kind', outcome.kind === 'failed' && outcome.reason === 'malformed');
    } finally { server.close(); }
  }
  // Unexpected status (e.g. 500) -> malformed classification, honest note.
  {
    const { server, base } = await bootScripted(500, '{"error":"internal_error"}');
    try {
      const outcome = await fetchCompilePackage(base, 'q', 5_000);
      check('unexpected 500 -> closed malformed classification', outcome.kind === 'failed' && outcome.reason === 'malformed');
    } finally { server.close(); }
  }
  // Timeout: delayed 200 beyond the client deadline -> timeout kind.
  {
    const { server, base } = await bootScripted(200, '{}', 400);
    try {
      const outcome = await fetchCompilePackage(base, 'q', 80);
      check('slow compile past client deadline -> timeout kind', outcome.kind === 'failed' && outcome.reason === 'timeout');
    } finally { server.close(); }
  }
  // Unreachable Atlas (connection refused).
  {
    const outcome = await fetchCompilePackage('http://127.0.0.1:9', 'q', 3_000);
    check('unreachable Atlas -> unavailable kind', outcome.kind === 'failed' && outcome.reason === 'unavailable');
  }

  // Full source-level policy wiring under failure (no agent process involved):
  {
    const requiredSource = createAtlasTurnContextSource({
      atlasBaseUrl: 'http://127.0.0.1:9', mode: 'required', timeoutMs: 2_000,
    });
    const aborted = await requiredSource.prepareContext('prompt needing context');
    check('required-mode TurnContextSource aborts before any spawn when Atlas is down',
      aborted.kind === 'abort');

    const enhancedSource = createAtlasTurnContextSource({
      atlasBaseUrl: 'http://127.0.0.1:9', mode: 'enhancement', timeoutMs: 2_000,
    });
    const skipped = await enhancedSource.prepareContext('prompt needing context');
    check('enhancement-mode TurnContextSource skips with honest metadata-only note',
      skipped.kind === 'skip' && typeof skipped.note === 'string' &&
        skipped.note === buildUnavailableNote('unavailable'));
  }

  // ===========================================================================
  // Part 3 — REAL entrypoint child vs LIVE stack (OpenCode stubbed)
  // ===========================================================================
  {
    // Repo-root relative paths (suite runs via npm from the repo root), the
    // same convention as verify-opencode-integration.ts.
    const tsxCli = join('node_modules', 'tsx', 'dist', 'cli.mjs');
    const entrypoint = join('server', 'src', 'agent-capture', 'opencode', 'memoryOpencodeDeliver.ts');
    const dir = mkdtempSync(join(tmpdir(), 'memory-deliver-live-'));
    try {
      const stubPath = join(dir, 'stub-opencode.js');
      writeFileSync(stubPath, `
        process.stdout.write(JSON.stringify({type:"step_start",timestamp:1787542124387,sessionID:"ses_livephase8",part:{type:"step-start"}}) + "\\n");
        process.stdout.write(JSON.stringify({type:"text",timestamp:1787542124400,sessionID:"ses_livephase8",part:{type:"text",text:"Baking happens only during dusk windows."}}) + "\\n");
        process.stdout.write(JSON.stringify({type:"step_finish",timestamp:1787542124713,sessionID:"ses_livephase8",part:{reason:"stop"}}) + "\\n");
      `, 'utf8');

      const child = spawnSync(
        process.execPath,
        [tsxCli, entrypoint],
        {
          encoding: 'utf8',
          input: `${FIXTURE_FACT}\n/exit\n`,
          timeout: 120_000,
          env: {
            ...process.env,
            // Quote-aware *_COMMAND form: node executing the official-format stub.
            OPENCODE_COMMAND: `"${process.execPath}" "${stubPath}"`,
            MEMORY_ATLAS_API_URL: BASE,
            MEMORY_ATLAS_CONTEXT_TIMEOUT_MS: '15000',
          },
        },
      );
      const stdout = child.stdout ?? '';
      const savedMatch = stdout.match(/saved session ([0-9a-f-]+)/);
      check('real delivery entrypoint child finalized a session', savedMatch !== null,
        (child.stderr ?? '').slice(0, 300));
      if (savedMatch) {
        const stored = await call(BASE, 'GET', `/api/sessions/${savedMatch[1]}`);
        const records = stored.body?.records ?? [];
        const authors = records.map((r: { author: string }) => r.author);
        check('persisted capture: human -> system(note) -> agent ordering',
          JSON.stringify(authors) === JSON.stringify(['human', 'system', 'agent']));
        const humanRecord = records.find((r: { author: string }) => r.author === 'human');
        const noteRecord = records.find((r: { author: string }) => r.author === 'system');
        check('human RawRecord holds ONLY the RAW prompt (composed text never captured)',
          humanRecord?.content === FIXTURE_FACT &&
            !JSON.stringify(records).includes('USER REQUEST:'));
        check('delivery note is metadata-only WITH the real approved memory id + fingerprint',
          typeof noteRecord?.content === 'string' &&
            noteRecord.content.includes(`ids=${memoryId}`) &&
            /fingerprint=sha256:[0-9a-f]{64}/.test(noteRecord.content) &&
            !noteRecord.content.includes(FIXTURE_FACT.slice(0, 20)) &&
            !noteRecord.content.includes('REFERENCE DATA'));
        check('assistant response captured verbatim from official-format events',
          records.some((r: { author: string; content: string }) =>
            r.author === 'agent' && r.content === 'Baking happens only during dusk windows.'));
      }
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  }

  console.log(failures.length === 0 ? '\nDELIVERY API VALIDATION: ALL PASS'
    : `\nDELIVERY API VALIDATION: ${failures.length} FAILURE(S)`);
  if (failures.length > 0) process.exitCode = 1;
}

main()
  .catch((error: Error) => {
    console.error(`Delivery API validation crashed: ${error.message}`);
    process.exitCode = 1;
  })
  .finally(() => closePool());
