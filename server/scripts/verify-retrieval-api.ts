/**
 * Live retrieval API validation.
 *
 * Part 1 runs against a running API server (repo convention):
 *   terminal 1: pnpm run db:up && pnpm run db:migrate && pnpm run api:start
 *   terminal 2: pnpm run test:retrieval-api
 *
 * Part 2 boots throwaway in-process app instances with fault-injected
 * embedding providers to prove the EmbeddingProviderError -> HTTP envelope
 * mapping end-to-end (the shared dev server always runs the healthy mock).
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
import { MockEmbeddingProvider, type MockEmbeddingMode } from '../src/infrastructure/llm/mockEmbeddingProvider';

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
): Promise<{ server: Server; base: string }> {
  getConfig();
  const app = createApiServer(createPostgresStore(), new MockExtractionProvider(), {
    provider: new MockEmbeddingProvider(embeddingMode),
    repository: createMemoryEmbeddingRepository(),
  });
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

  // Fixture: project + session + record so provenance resolves.
  const projectId = generateUuid7();
  await call(BASE, 'POST', '/api/projects', {
     id: projectId, name: `Phase6 Search ${Date.now()}`, status: 'active',
     createdAt: iso(), updatedAt: iso(),
  });
  const sessionId = generateUuid7();
  const recordId = generateUuid7();
  const ingest = await call(BASE, 'POST', '/api/sessions', {
    session: {
      id: sessionId, projectId, title: 'Retrieval API session', kind: 'coding_agent',
      startedAt: iso(-5), understandingStatus: 'pending', originTool: 'phase6-api-test',
    },
    records: [{
      id: recordId, sessionId, sequence: 0, kind: 'message', author: 'human',
      content: 'The Zephyr export pipeline should retry transient failures.', occurredAt: iso(-4),
    }],
  });
  check('fixture ingestion -> 201', ingest.status === 201);

  // Approval triggers the embed-on-approve hook (best-effort, sync).
  const memoryId = generateUuid7();
  const approved = await call(BASE, 'POST', '/api/memories', {
    id: memoryId,
    type: 'decision',
    scope: 'project',
    projectId,
    featureIds: [],
    title: 'Zephyr export pipeline retries transient failures',
    content: 'Export jobs retry transient network failures three times before reporting.',
    summary: 'Zephyr export pipeline retries transient failures three times.',
    importance: 'high',
    confidence: 0.9,
     status: 'active',
     origin: 'human',
     tags: ['export', 'reliability'],
    sources: [{ id: generateUuid7(), kind: 'raw_record', role: 'primary', sessionId, recordId }],
    corpus: 'fixture',
    createdAt: iso(), updatedAt: iso(),
  });
  check('POST /api/memories -> 201 (approval unaffected by hook)', approved.status === 201);

  // The hook is synchronous under the mock provider, so the memory is
  // semantically searchable IMMEDIATELY after approval.
  const instant = await call(BASE, 'POST', '/api/memories/search', {
    query: 'Zephyr export pipeline retries', projectId, limit: 3, corpus: 'fixture',
  });
  check('approved memory is searchable immediately after approval (embed-on-approve)',
    instant.status === 200 &&
      instant.body?.results?.some((r: { memory: { id: string } }) => r.memory.id === memoryId));

  // Result contract.
  const topHit = instant.body?.results?.[0];
  check('result contract: full aggregate + similarity + embedding meta, no vectors',
    topHit !== undefined &&
      typeof topHit.memory?.id === 'string' && typeof topHit.memory?.title === 'string' &&
      Array.isArray(topHit.memory?.sources) &&
      typeof topHit.similarity === 'number' && !Number.isNaN(topHit.similarity) &&
      topHit.embedding?.provider === 'mock' && typeof topHit.embedding?.model === 'string' &&
      !('vector' in topHit) && !('embedding_vector' in topHit));
  check('meta exposes hybrid candidate counts, never raw provider details',
    Number.isInteger(instant.body?.meta?.lexicalCandidates) &&
      Number.isInteger(instant.body?.meta?.semanticCandidates) &&
      Number.isInteger(instant.body?.meta?.duplicatesCollapsed) &&
      typeof instant.body?.meta?.provider === 'string' &&
      typeof instant.body?.meta?.model === 'string');

  // On-demand reindex endpoint.
  const reindexed = await call(BASE, 'POST', `/api/memories/${memoryId}/embed`, {});
  check('POST /api/memories/:id/embed -> 200 status=current (idempotent)',
    reindexed.status === 200 && reindexed.body?.status === 'current');
  const missingEmbed = await call(BASE, 'POST', `/api/memories/${generateUuid7()}/embed`, {});
  check('embed unknown memory -> 404', missingEmbed.status === 404);

  // Validation envelopes.
  const emptyQuery = await call(BASE, 'POST', '/api/memories/search', { query: '   ' });
  check('blank query -> 400 validation_failed',
    emptyQuery.status === 400 && emptyQuery.body?.error === 'validation_failed');
  const missingQuery = await call(BASE, 'POST', '/api/memories/search', {});
  check('missing query -> 400', missingQuery.status === 400);
  const oversizedQuery = await call(BASE, 'POST', '/api/memories/search', { query: 'x'.repeat(600) });
  check('query beyond 512 chars -> 400', oversizedQuery.status === 400);
  const badLimitZero = await call(BASE, 'POST', '/api/memories/search', { query: 'ok', limit: 0 });
  const badLimitBig = await call(BASE, 'POST', '/api/memories/search', { query: 'ok', limit: 51 });
  const badLimitType = await call(BASE, 'POST', '/api/memories/search', { query: 'ok', limit: 'five' });
  check('limit 0 / 51 / non-integer -> 400',
    badLimitZero.status === 400 && badLimitBig.status === 400 && badLimitType.status === 400);
  const badScope = await call(BASE, 'POST', '/api/memories/search', { query: 'ok', scope: 'galaxy' });
  const badType = await call(BASE, 'POST', '/api/memories/search', { query: 'ok', type: 'gossip' });
  const badStatus = await call(BASE, 'POST', '/api/memories/search', { query: 'ok', statuses: ['deleted'] });
  check('bad scope/type/status enums -> 400 without touching the provider',
    badScope.status === 400 && badType.status === 400 && badStatus.status === 400);

  const malformedProject = await call(BASE, 'POST', '/api/memories/search',
    { query: 'ok', projectId: 'not-a-uuid' });
  check('malformed projectId uuid -> 400 malformed_identifier',
    malformedProject.status === 400 && malformedProject.body?.error === 'malformed_identifier');
  const unknownProject = await call(BASE, 'POST', '/api/memories/search',
    { query: 'ok', projectId: generateUuid7() });
  check('unknown projectId -> 404 not_found',
    unknownProject.status === 404 && unknownProject.body?.error === 'not_found');

  // Lifecycle opt-in over HTTP: archived memories only via explicit statuses.
  const archived = await call(BASE, 'POST', `/api/memories/${memoryId}/lifecycle`,
    { to: 'archived', actor: 'human' });
  check('lifecycle active->archived -> 200', archived.status === 200);
  const defaultSearch = await call(BASE, 'POST', '/api/memories/search',
    { query: 'Zephyr export pipeline retries', projectId, corpus: 'fixture' });
  check('archived memory absent from default search',
    !defaultSearch.body?.results?.some((r: { memory: { id: string } }) => r.memory.id === memoryId));
  const archivedOptIn = await call(BASE, 'POST', '/api/memories/search', {
    query: 'Zephyr export pipeline retries', projectId, statuses: ['archived'], corpus: 'fixture',
  });
  check('archived memory retrievable ONLY with explicit statuses',
    archivedOptIn.body?.results?.some((r: { memory: { id: string } }) => r.memory.id === memoryId) &&
      archivedOptIn.body.results.every((r: { memory: { status: string } }) => r.memory.status === 'archived'));

  // Complementarity: structured listing remains available alongside search.
  const listing = await call(BASE, 'GET', `/api/memories?projectId=${projectId}&status=archived&corpus=fixture`);
  check('GET /api/memories still lists structurally (complementary)',
    listing.status === 200 && Array.isArray(listing.body) &&
      listing.body.some((m: { id: string }) => m.id === memoryId));

  // ===========================================================================
  // Part 2 — in-process instances prove EmbeddingProviderError HTTP mapping
  // ===========================================================================
  for (const [mode, expectedStatus, expectedCode] of [
    ['provider_error', 502, 'embedding_unavailable'],
    ['timeout', 504, 'embedding_timeout'],
    ['rate_limit', 429, 'embedding_rate_limit'],
    ['dimension_mismatch', 500, 'embedding_dimension_mismatch'],
    ['malformed', 500, 'embedding_malformed'],
  ] as const) {
    const { server, base } = await bootInProcess(mode);
    try {
      const response = await call(base, 'POST', '/api/memories/search', { query: 'anything at all' });
      check(`${mode} -> ${expectedStatus} ${expectedCode}`,
        response.status === expectedStatus && response.body?.error === expectedCode,
        `got ${response.status}/${response.body?.error}`);
    } finally {
      server.close();
    }
  }

  // Approval survives an embedding outage end-to-end (prime directive).
  {
    const { server, base } = await bootInProcess('provider_error');
    try {
      const failingProject = generateUuid7();
      await call(base, 'POST', '/api/projects', {
        id: failingProject, name: `Phase6 Outage ${Date.now()}`, status: 'active',
        createdAt: iso(), updatedAt: iso(),
      });
      const approvedDuringOutage = await call(base, 'POST', '/api/memories', {
        id: generateUuid7(),
        type: 'lesson', scope: 'project', projectId: failingProject, featureIds: [],
        title: 'Approval survives embedding outages',
        content: 'Canonical knowledge creation is independent of derived-data infrastructure.',
        summary: 'Approval flow tolerates embedding infrastructure failure.',
         importance: 'medium', confidence: 0.9, status: 'active', origin: 'human',
         tags: ['resilience'],
        sources: [{ id: generateUuid7(), kind: 'human_entry', role: 'primary' }],
        createdAt: iso(), updatedAt: iso(),
      });
      const durable = await call(base, 'GET', `/api/memories/${approvedDuringOutage.body?.id ?? 'x'}`);
      check('memory approved during provider outage -> 201 + durable',
        approvedDuringOutage.status === 201 && durable.status === 200 &&
        durable.body?.status === 'active');
    } finally {
      server.close();
    }
  }

  console.log(failures.length === 0 ? '\nLIVE RETRIEVAL API VALIDATION: ALL PASS'
    : `\nLIVE RETRIEVAL API VALIDATION: ${failures.length} FAILURE(S)`);
  if (failures.length > 0) process.exitCode = 1;
}

main()
  .catch((error: Error) => {
    console.error(`Retrieval API validation crashed: ${error.message}`);
    process.exitCode = 1;
  })
  .finally(() => closePool());
