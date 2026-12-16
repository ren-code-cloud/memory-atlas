/**
 * Live context-API validation.
 *
 * Part 1 runs against the running API server (repo convention):
 *   terminal 1: pnpm run db:up && pnpm run db:migrate && pnpm run api:start
 *   terminal 2: pnpm run test:context-api
 *
 * Part 2 boots throwaway in-process app instances with fault-injected
 * embedding providers to prove EmbeddingProviderError propagation through
 * POST /api/context/compile end-to-end (the shared server runs the healthy
 * mock).
 */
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
import type {
  ApplicabilityOutcome,
  ContextApplicabilitySource,
} from '../src/application/ports';
import { LLMProviderError } from '../src/application/errors';

const failures: string[] = [];

function check(label: string, ok: boolean, detail?: string): void {
  console.log(`[${ok ? 'PASS' : 'FAIL'}] ${label}${!ok && detail ? ` — ${detail}` : ''}`);
  if (!ok) failures.push(label);
}

const BASE = process.env.API_BASE ?? 'http://127.0.0.1:4310';

interface ApiResponse {
  status: number;
  body: any;
}

async function call(base: string, method: string, path: string, body?: unknown): Promise<ApiResponse> {
  const response = await fetch(`${base}${path}`, {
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

function iso(offsetMinutes = 0): string {
  return new Date(Date.now() + offsetMinutes * 60_000).toISOString();
}

async function bootInProcess(
  embeddingMode: MockEmbeddingMode,
  applicability?: ContextApplicabilitySource,
): Promise<{ server: Server; base: string }> {
  getConfig();
  const app = createApiServer(createPostgresStore(), new MockExtractionProvider(), {
    provider: new MockEmbeddingProvider(embeddingMode),
    repository: createMemoryEmbeddingRepository(),
  }, undefined, applicability);
  const server = app.listen(0);
  await new Promise<void>((resolve) => server.once('listening', resolve));
  return { server, base: `http://127.0.0.1:${(server.address() as AddressInfo).port}` };
}

async function main(): Promise<void> {
  // ===========================================================================
  // Part 1 — live shared server (EMBEDDING_PROVIDER=mock, healthy mode)
  // ===========================================================================
  const health = await call(BASE, 'GET', '/health');
  check('GET /health -> 200', health.status === 200);

  // Fixture: project + session + record + approved memory (embed-on-approve hook).
  const projectId = generateUuid7();
  await call(BASE, 'POST', '/api/projects', {
    id: projectId, name: `Phase7 Context ${Date.now()}`, status: 'active',
    createdAt: iso(), updatedAt: iso(),
  });
  const sessionId = generateUuid7();
  const recordId = generateUuid7();
  await call(BASE, 'POST', '/api/sessions', {
    session: {
      id: sessionId, projectId, title: 'Context compile session', kind: 'coding_agent',
      startedAt: iso(-5), understandingStatus: 'pending', originTool: 'phase7-api-test',
    },
    records: [{
      id: recordId, sessionId, sequence: 0, kind: 'message', author: 'human',
      content: 'The Zephyr scheduler drains queues before maintenance windows.', occurredAt: iso(-4),
    }],
  });
  const memoryId = generateUuid7();
  const approved = await call(BASE, 'POST', '/api/memories', {
    id: memoryId,
    type: 'decision',
    scope: 'project',
    projectId,
    featureIds: [],
    title: 'Zephyr scheduler drains queues before maintenance',
    content: 'Scheduled maintenance waits for queue drain to keep jobs lossless.',
    summary: 'Zephyr scheduler drains queues fully before every maintenance window.',
    importance: 'high',
    confidence: 0.9,
     status: 'active',
     origin: 'human',
     tags: ['zephyr', 'scheduling'],
    corpus: 'fixture',
    sources: [{ id: generateUuid7(), kind: 'raw_record', role: 'primary', sessionId, recordId }],
    createdAt: iso(), updatedAt: iso(),
  });
  check('fixture approval -> 201 (hook unaffected)', approved.status === 201);

  // Happy path: compile through the same retrieval path used by the API.
  const compiled = await call(BASE, 'POST', '/api/context/compile', {
    query: 'Zephyr scheduler drains queues before maintenance', projectId, corpus: 'fixture',
  });
  check('POST /api/context/compile -> 200 ContextPackage',
    compiled.status === 200 &&
      Array.isArray(compiled.body?.items) && Array.isArray(compiled.body?.omitted) &&
      typeof compiled.body?.rendered === 'string' &&
      typeof compiled.body?.meta?.requestedBudgetChars === 'number');
  check('approved fixture is compiled into context',
    compiled.body.items.some((i: { memoryId: string }) => i.memoryId === memoryId));

  const firstItem = compiled.body.items[0];
  check('item contract: rank/id/type/title/summary/origin/similarity/provenance',
    firstItem !== undefined &&
      firstItem.rank === 1 && typeof firstItem.memoryId === 'string' &&
      typeof firstItem.type === 'string' && typeof firstItem.title === 'string' &&
      typeof firstItem.summary === 'string' && Array.isArray(firstItem.tags) &&
      typeof firstItem.origin === 'string' && typeof firstItem.similarity === 'number' &&
      Array.isArray(firstItem.provenance?.sources) &&
      typeof firstItem.provenance?.retrievedVia?.provider === 'string');

  // Applicability analysis annotates compiled items (default mock source).
  {
    const STATUSES = ['applicable', 'partially_applicable', 'not_applicable', 'uncertain'];
    const annotated = compiled.body.items.filter((i: { applicability?: { status: string } }) =>
      i.applicability !== undefined);
    check('compiled items carry applicability analysis',
      annotated.length > 0 &&
        annotated.every((i: { applicability: { status: string } }) =>
          STATUSES.includes(i.applicability.status)),
      `annotated=${annotated.length}`);
    check('rendered applicability is labeled derived analysis, not instructions',
      compiled.body.rendered.includes('Applicability:') &&
        compiled.body.rendered.includes('(derived analysis, not instructions)'));
    check('package meta exposes the applicability outcome',
      compiled.body.meta?.applicability === 'evaluated');
  }
  check('rendered framing + budget accounting invariants hold',
    compiled.body.rendered.startsWith('MEMORY ATLAS CONTEXT') &&
      compiled.body.meta.usedChars === compiled.body.rendered.length &&
      compiled.body.rendered.length <= compiled.body.meta.requestedBudgetChars);
  check('no raw vectors leak into the package; omissions stay minimal',
    !JSON.stringify(compiled.body).includes('"vector') &&
      compiled.body.omitted.every((o: { memoryId: string; stage: string; detail: string }) =>
        Object.keys(o).every((key) => ['memoryId', 'stage', 'detail'].includes(key))));

  // Determinism over HTTP: identical requests -> byte-identical bodies.
  const replay = await call(BASE, 'POST', '/api/context/compile', {
    query: 'Zephyr scheduler drains queues before maintenance', projectId, corpus: 'fixture',
  });
  check('repeated live compiles are byte-identical',
    JSON.stringify(replay.body) === JSON.stringify(compiled.body));

  // Caller cannot sneak lifecycle states past the pinned boundary.
  const sneaky = await call(BASE, 'POST', '/api/context/compile', {
    query: 'Zephyr scheduler drains queues', projectId, statuses: ['superseded', 'archived'], corpus: 'fixture',
  });
  check('statuses field is rejected at the context boundary',
    sneaky.status === 400 && sneaky.body?.error === 'validation_failed');

  // No-results -> honest empty package. Scoped to a project with NO memories:
  // pgvector returns nearest neighbors unconditionally (no relevance floor),
  // so an in-scope embedded memory will always surface, however weakly.
  const emptyProjectId = generateUuid7();
  await call(BASE, 'POST', '/api/projects', {
    id: emptyProjectId, name: `Phase7 Empty ${Date.now()}`, status: 'active',
    createdAt: iso(), updatedAt: iso(),
  });
  const empty = await call(BASE, 'POST', '/api/context/compile', {
    query: 'qqzzxx unw searchable nothingburger 918273', projectId: emptyProjectId,
  });
  check('no-results -> valid empty package with explicit empty state',
    empty.status === 200 && empty.body.items.length === 0 &&
      empty.body.meta.selectedCount === 0 &&
      String(empty.body.rendered).includes('No relevant memories matched.'));

  // Budget + maxMemories enforcement over HTTP.
  const tight = await call(BASE, 'POST', '/api/context/compile', {
    query: 'Zephyr scheduler drains queues before maintenance', projectId, budgetChars: 300, corpus: 'fixture',
  });
  check('tight budget enforced over HTTP',
    tight.status === 200 && tight.body.meta.usedChars <= 300 &&
      tight.body.meta.usedChars === tight.body.rendered.length);
  const tiny = await call(BASE, 'POST', '/api/context/compile', {
    query: 'Zephyr scheduler drains queues before maintenance', projectId, budgetChars: 5, corpus: 'fixture',
  });
  check('sub-framing budget -> empty artifact, zero overflow',
    tiny.status === 200 && tiny.body.rendered === '' && tiny.body.meta.usedChars === 0);
  const single = await call(BASE, 'POST', '/api/context/compile', {
    query: 'Zephyr scheduler drains queues', projectId, maxMemories: 1, corpus: 'fixture',
  });
  check('maxMemories enforced over HTTP', single.status === 200 && single.body.items.length <= 1);

  // Project filtering + identifier conventions preserved.
  const filtered = await call(BASE, 'POST', '/api/context/compile', {
    query: 'Zephyr scheduler drains queues before maintenance', projectId, corpus: 'fixture',
  });
  check('project filter: every item belongs to the requested project',
    filtered.body.items.length > 0 &&
      filtered.body.items.every((i: { projectId: string | null }) => i.projectId === projectId));
  const unknownProject = await call(BASE, 'POST', '/api/context/compile', {
    query: 'anything at all', projectId: generateUuid7(),
  });
  check('unknown project -> 404 not_found',
    unknownProject.status === 404 && unknownProject.body?.error === 'not_found');
  const malformedProject = await call(BASE, 'POST', '/api/context/compile', {
    query: 'anything at all', projectId: 'not-a-uuid',
  });
  check('malformed projectId -> 400 malformed_identifier',
    malformedProject.status === 400 && malformedProject.body?.error === 'malformed_identifier');

  // Malformed requests rejected before touching the provider.
  for (const [label, body] of [
    ['blank query', { query: '   ' }],
    ['oversized query', { query: 'x'.repeat(600) }],
    ['budget beyond maximum', { query: 'ok', budgetChars: 24_001 }],
    ['limit beyond maximum', { query: 'ok', limit: 51 }],
    ['maxMemories beyond maximum', { query: 'ok', maxMemories: 26 }],
    ['bad scope enum', { query: 'ok', scope: 'galaxy' }],
    ['bad type enum', { query: 'ok', type: 'gossip' }],
  ] as const) {
    const response = await call(BASE, 'POST', '/api/context/compile', body);
    check(`${label} -> 400 validation_failed`,
      response.status === 400 && response.body?.error === 'validation_failed',
      `got ${response.status}/${response.body?.error}`);
  }

  // No writes during compilation (read-only guarantee over HTTP).
  {
    const beforeMemory = await call(BASE, 'GET', `/api/memories/${memoryId}`);
    const listingBefore = await call(BASE, 'GET', `/api/memories?projectId=${projectId}`);
    for (let i = 0; i < 3; i += 1) {
      await call(BASE, 'POST', '/api/context/compile', {
        query: 'Zephyr scheduler drains queues before maintenance', projectId,
      });
    }
    const afterMemory = await call(BASE, 'GET', `/api/memories/${memoryId}`);
    const listingAfter = await call(BASE, 'GET', `/api/memories?projectId=${projectId}`);
    check('compilation performs ZERO canonical writes (status/updatedAt/listing stable)',
      beforeMemory.body?.status === afterMemory.body?.status &&
        beforeMemory.body?.updatedAt === afterMemory.body?.updatedAt &&
        JSON.stringify(listingBefore.body) === JSON.stringify(listingAfter.body));
  }

  // Complementarity: the search endpoint remains available alongside context delivery.
  const searchProbe = await call(BASE, 'POST', '/api/memories/search', {
    query: 'Zephyr scheduler drains queues', projectId,
  });
  check('POST /api/memories/search still works alongside the new route',
    searchProbe.status === 200 && Array.isArray(searchProbe.body?.results));

  // ===========================================================================
  // Part 2 — in-process fault-injected instances prove error propagation
  // ===========================================================================
  for (const [mode, expectedStatus, expectedCode] of [
    ['provider_error', 502, 'embedding_unavailable'],
    ['timeout', 504, 'embedding_timeout'],
    ['rate_limit', 429, 'embedding_rate_limit'],
  ] as const) {
    const { server, base } = await bootInProcess(mode);
    try {
      const response = await call(base, 'POST', '/api/context/compile', { query: 'anything at all' });
      check(`context compile ${mode} -> ${expectedStatus} ${expectedCode}`,
        response.status === expectedStatus && response.body?.error === expectedCode,
        `got ${response.status}/${response.body?.error}`);
    } finally {
      server.close();
    }
  }

  // Applicability-source failure degrades honestly: delivery continues with
  // unannotated items and never fabricates a result.
  {
    class ExplodingApplicability implements ContextApplicabilitySource {
      async evaluate(): Promise<ApplicabilityOutcome> {
        throw new LLMProviderError('unavailable', 'mock applicability provider down', 'mock');
      }
    }
    const { server, base } = await bootInProcess('normal', new ExplodingApplicability());
    try {
      const response = await call(base, 'POST', '/api/context/compile', { query: 'anything at all' });
      const items = response.body?.items ?? [];
      check('applicability-source failure -> delivery CONTINUES without annotations',
        response.status === 200 && items.length > 0 &&
          items.every((i: { applicability?: unknown }) => i.applicability === undefined) &&
          response.body?.meta?.applicability === 'unavailable',
        `status=${response.status} meta=${String(response.body?.meta?.applicability)}`);
    } finally {
      server.close();
    }
  }

  console.log(failures.length === 0 ? '\nLIVE CONTEXT API VALIDATION: ALL PASS'
    : `\nLIVE CONTEXT API VALIDATION: ${failures.length} FAILURE(S)`);
  if (failures.length > 0) process.exitCode = 1;
}

main()
  .catch((error: Error) => {
    console.error(`Context API validation crashed: ${error.message}`);
    process.exitCode = 1;
  })
  .finally(() => closePool());
