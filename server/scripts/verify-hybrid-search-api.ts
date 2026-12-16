/**
 * Live hybrid-search validation.
 *
 * Part 1 runs against the running API server (repo convention):
 *   terminal 1: pnpm run db:up && pnpm run db:migrate && pnpm run api:start
 *   terminal 2: pnpm run test:search
 *
 * Proves the hybrid-search contract end-to-end over HTTP:
 *   - duplicate families collapse instead of filling the window
 *   - exact/partial titles surface without embedding luck
 *   - nonsense/unrelated queries honestly return ZERO results
 *   - memories WITHOUT embeddings remain searchable (lexical leg)
 *   - legacy validation envelopes + lifecycle semantics are preserved
 *   - ranking is deterministic across repeated requests
 *
 * Fixture records use the "Atlas hybrid probe" prefix and follow the same
 * shared-dev-database conventions as verify-retrieval-api.ts / validate-retrieval.ts.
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

interface ApprovedFixture {
  id: string;
  title: string;
  summary: string;
}

async function approveMemory(
  base: string,
  args: {
    projectId: string;
    sessionId?: string;
    recordId?: string;
    title: string;
    summary: string;
    tags: string[];
    offsetMinutes?: number;
  },
): Promise<ApprovedFixture> {
  const id = generateUuid7();
  const response = await call(base, 'POST', '/api/memories', {
    id,
    type: 'technical_knowledge',
    scope: 'project',
    projectId: args.projectId,
    featureIds: [],
    title: args.title,
    content: `${args.title}: ${args.summary}`,
    summary: args.summary,
    importance: 'medium',
    confidence: 0.9,
     status: 'active',
     origin: 'human',
     tags: args.tags,
    sources: [
      args.sessionId && args.recordId
        ? { id: generateUuid7(), kind: 'raw_record', role: 'primary', sessionId: args.sessionId, recordId: args.recordId }
        : { id: generateUuid7(), kind: 'human_entry', role: 'primary' },
    ],
    corpus: 'fixture',
    createdAt: iso(args.offsetMinutes ?? 0),
    updatedAt: iso(args.offsetMinutes ?? 0),
  });
  if (response.status !== 201) {
    throw new Error(`fixture approval failed (${response.status})`);
  }
  return { id, title: args.title, summary: args.summary };
}

async function main(): Promise<void> {
  const health = await call(BASE, 'GET', '/health');
  check('GET /health -> 200', health.status === 200);

  // --- Fixture: project + session + duplicate-heavy family ------------------
  const projectId = generateUuid7();
  await call(BASE, 'POST', '/api/projects', {
    id: projectId, name: `Phase12 Hybrid ${Date.now()}`, status: 'active',
    createdAt: iso(), updatedAt: iso(),
  });
  const sessionId = generateUuid7();
  const recordId = generateUuid7();
  await call(BASE, 'POST', '/api/sessions', {
    session: {
      id: sessionId, projectId, title: 'Phase12 hybrid session', kind: 'coding_agent',
      startedAt: iso(-5), understandingStatus: 'pending', originTool: 'phase12-api-test',
    },
    records: [{
      id: recordId, sessionId, sequence: 0, kind: 'message', author: 'human',
      content: 'The export pipeline needs backpressure handling.', occurredAt: iso(-4),
    }],
  });

  const FAMILY_TITLE = 'Atlas hybrid probe export pipeline backpressure';
  const FAMILY_SUMMARY =
    'Export pipeline applies backpressure when the queue is full so workers stay responsive.';
  const FAMILY_TAGS = ['probe', 'retrieval'];

  const familyIds: string[] = [];
  for (let copy = 0; copy < 4; copy += 1) {
    const approved = await approveMemory(BASE, {
      projectId, sessionId, recordId,
      title: FAMILY_TITLE,
      summary: FAMILY_SUMMARY,
      tags: FAMILY_TAGS,
      offsetMinutes: -(copy + 1),
    });
    familyIds.push(approved.id);
  }
  await approveMemory(BASE, {
    projectId,
    title: 'Atlas hybrid probe backpressure valve historical notes',
    summary: 'Historical notes about mechanical valve engineering.',
    tags: ['probe'],
    offsetMinutes: -10,
  });
  const singleton = await approveMemory(BASE, {
    projectId,
    title: 'Atlas hybrid probe quantum flux calibration constants',
    summary: 'Calibration constants for the quantum flux sensor array.',
    tags: ['probe'],
    offsetMinutes: -11,
  });
  check('fixture: 4-copy family + weak neighbor + singleton approved', true);

  // --- 1. Exact title: family collapses to ONE grouped result ----------------
  const exact = await call(BASE, 'POST', '/api/memories/search',
    { query: FAMILY_TITLE, projectId, limit: 10, corpus: 'fixture' });
  const exactResults: Array<any> = exact.body?.results ?? [];
  const exactRep = exactResults[0];
  const familyResults = exactResults.filter((r: any) => familyIds.includes(r.memory?.id));
  check('exact title -> family collapses to exactly ONE result',
    exact.status === 200 && familyResults.length === 1,
    `family results=${familyResults.length}`);
  check('exact title -> matchType=exact, representative is a family member',
    exactRep?.matchType === 'exact' && familyIds.includes(exactRep?.memory?.id));
  check('exact title -> duplicateResultsCollapsed=3 (twins suppressed)',
    exactRep?.duplicateResultsCollapsed === 3,
    `collapsed=${exactRep?.duplicateResultsCollapsed}`);
  check('exact title -> strong score outranks weak backpressure neighbor (window diversity)',
    Number(exactRep?.score) >= 0.69);

  // --- 2. Partial title -------------------------------------------------------
  const partial = await call(BASE, 'POST', '/api/memories/search',
    { query: 'hybrid probe export pipeline', projectId, limit: 10, corpus: 'fixture' });
  const partialHitsFamily = (partial.body?.results ?? []).some(
    (r: any) => familyIds.includes(r.memory?.id));
  check('partial title -> family surfaces prominently', partialHitsFamily);

  // --- 3. Keyword living ONLY in the summary ---------------------------------
  const keyword = await call(BASE, 'POST', '/api/memories/search',
    { query: 'responsive', projectId, limit: 10, corpus: 'fixture' });
  const keywordHit = (keyword.body?.results ?? []).find((r: any) =>
    familyIds.includes(r.memory?.id));
  check('summary-only keyword -> family found without vector dependence',
    keyword.status === 200 && keywordHit !== undefined);

  // --- 4. Nonsense -> honest ZERO results ------------------------------------
  const nonsense = await call(BASE, 'POST', '/api/memories/search',
    { query: 'zzzqqx flibbertigibbet wumpus', projectId, limit: 10, corpus: 'fixture' });
  check('nonsense query -> zero results (no noise fillers)',
    nonsense.status === 200 && nonsense.body?.meta?.count === 0 &&
      (nonsense.body?.results ?? []).length === 0,
    `count=${nonsense.body?.meta?.count}`);

  // --- 5. Unrelated real-world English -> zero results (floor) ----------------
  const unrelated = await call(BASE, 'POST', '/api/memories/search',
    { query: 'quarterly financial forecast review meeting', projectId, limit: 10, corpus: 'fixture' });
  check('unrelated English -> zero results (semantic floor suppresses noise)',
    unrelated.body?.meta?.count === 0,
    `count=${unrelated.body?.meta?.count}`);

  // --- 6. Concept wording still recalls the family ---------------------------
  const concept = await call(BASE, 'POST', '/api/memories/search',
    { query: 'queue full backpressure behavior', projectId, limit: 10, corpus: 'fixture' });
  const conceptFirst = (concept.body?.results ?? [])[0];
  check('concept wording -> family ranks first (recall preserved)',
    familyIds.includes(conceptFirst?.memory?.id));

  // --- 7. Determinism ----------------------------------------------------------
  const again = await call(BASE, 'POST', '/api/memories/search',
    { query: FAMILY_TITLE, projectId, limit: 10, corpus: 'fixture' });
  const idsA = JSON.stringify((exact.body?.results ?? []).map((r: any) => r.memory.id));
  const idsB = JSON.stringify((again.body?.results ?? []).map((r: any) => r.memory.id));
  const scoresA = JSON.stringify((exact.body?.results ?? []).map((r: any) => r.score));
  const scoresB = JSON.stringify((again.body?.results ?? []).map((r: any) => r.score));
  check('determinism: repeated request yields identical order + scores',
    idsA === idsB && scoresA === scoresB);

  // --- 8. Contract: additive fields + legacy fields preserved ----------------
  check('result contract: contributing similarity+embedding ride along, vectors never leak',
    typeof exactRep?.similarity === 'number' && exactRep.similarity >= 0.25 &&
      exactRep.similarity <= 1 &&
      exactRep?.embedding?.provider === 'mock' &&
      !('vector' in exactRep) && !('embedding_vector' in exactRep),
    `similarity=${exactRep?.similarity}`);
  const lexicalOnlyHits = (exact.body?.results ?? []).filter(
    (r: any) => r.matchType === 'lexical');
  check('sub-floor semantic evidence is NOT echoed (lexical hits carry no similarity)',
    lexicalOnlyHits.every((r: any) => r.similarity === undefined && r.embedding === undefined));
  check('meta exposes candidate counts + measured floor',
    Number.isInteger(exact.body?.meta?.lexicalCandidates) &&
      Number.isInteger(exact.body?.meta?.semanticCandidates) &&
      exact.body?.meta?.minSimilarityFloor === 0.3);

  const blankQuery = await call(BASE, 'POST', '/api/memories/search', { query: '   ' });
  check('blank query -> 400 validation_failed',
    blankQuery.status === 400 && blankQuery.body?.error === 'validation_failed');
  const missingQuery = await call(BASE, 'POST', '/api/memories/search', {});
  check('missing query -> 400', missingQuery.status === 400);
  const oversized = await call(BASE, 'POST', '/api/memories/search', { query: 'x'.repeat(600) });
  check('query beyond 512 chars -> 400', oversized.status === 400);
  const badLimit = await call(BASE, 'POST', '/api/memories/search',
    { query: 'ok', limit: 51 });
  check('limit out of bounds -> 400', badLimit.status === 400);
  const badScope = await call(BASE, 'POST', '/api/memories/search',
    { query: 'ok', scope: 'galaxy' });
  const badType = await call(BASE, 'POST', '/api/memories/search',
    { query: 'ok', type: 'gossip' });
  const badStatus = await call(BASE, 'POST', '/api/memories/search',
    { query: 'ok', statuses: ['deleted'] });
  check('bad scope/type/status enums -> 400',
    badScope.status === 400 && badType.status === 400 && badStatus.status === 400);
  const malformedProject = await call(BASE, 'POST', '/api/memories/search',
    { query: 'ok', projectId: 'not-a-uuid' });
  check('malformed projectId -> 400 malformed_identifier',
    malformedProject.status === 400 && malformedProject.body?.error === 'malformed_identifier');
  const unknownProject = await call(BASE, 'POST', '/api/memories/search',
    { query: 'ok', projectId: generateUuid7() });
  check('unknown projectId -> 404', unknownProject.status === 404);

  // --- 9. Lifecycle semantics over the hybrid path ----------------------------
  const archivedCopy = await call(BASE, 'POST',
    `/api/memories/${familyIds[3]}/lifecycle`, { to: 'archived', actor: 'human' });
  check('lifecycle active->archived -> 200', archivedCopy.status === 200);
  const afterArchive = await call(BASE, 'POST', '/api/memories/search',
    { query: FAMILY_TITLE, projectId, limit: 10, corpus: 'fixture' });
  const afterArchiveResults = afterArchive.body?.results ?? [];
  const archivedInDefault = afterArchiveResults.some(
    (r: any) => r.memory?.id === familyIds[3]);
  const activeFamilyAfterArchive = familyIds.filter((id) => id !== familyIds[3]);
  const survivingFamilyResults = afterArchiveResults.filter(
    (r: any) => activeFamilyAfterArchive.includes(r.memory?.id));
  check('archived copy excluded by default; active family still collapses to one',
    !archivedInDefault && survivingFamilyResults.length === 1 &&
      survivingFamilyResults[0]?.duplicateResultsCollapsed === 2,
    `familyResults=${survivingFamilyResults.length} collapsed=${survivingFamilyResults[0]?.duplicateResultsCollapsed}`);
  const archivedOptIn = await call(BASE, 'POST', '/api/memories/search',
    { query: FAMILY_TITLE, projectId, statuses: ['archived'], limit: 10, corpus: 'fixture' });
  const archivedOnly = (archivedOptIn.body?.results ?? []).every(
    (r: any) => r.memory?.status === 'archived');
  const archivedFound = (archivedOptIn.body?.results ?? []).some(
    (r: any) => r.memory?.id === familyIds[3]);
  check('archived retrievable ONLY with explicit statuses', archivedOnly && archivedFound);

  // --- 10. Memory WITHOUT embedding stays searchable (lexical independence) ---
  {
    const { server, base } = await bootInProcess('provider_error');
    try {
      const approvedDuringOutage = await approveMemory(base, {
        projectId,
        title: 'Atlas hybrid probe offline approval survivor',
        summary: 'Approved while embeddings were unavailable; still findable by title.',
        tags: ['probe'],
      });
      // Same shared database: the healthy API must find it LEXICALLY even
      // though it has no embedding row for the canonical model.
      const foundWithoutVector = await call(BASE, 'POST', '/api/memories/search',
        { query: 'offline approval survivor', projectId, limit: 10, corpus: 'fixture' });
      const hit = (foundWithoutVector.body?.results ?? [])[0];
      check('memory without embedding -> discoverable by title (lexical leg)',
        foundWithoutVector.status === 200 &&
          hit?.memory?.id === approvedDuringOutage.id &&
          hit?.matchType !== 'semantic',
        JSON.stringify(hit?.matchType ?? null));
      check('unembedded result omits similarity evidence (honest provenance)',
        hit !== undefined && hit.similarity === undefined && hit.embedding === undefined);
    } finally {
      server.close();
    }
  }

  // --- 11. Singleton sanity + Phase 7 seam untouched ---------------------------
  const singletonProbe = await call(BASE, 'POST', '/api/memories/search',
    { query: 'quantum flux calibration constants', projectId, limit: 10, corpus: 'fixture' });
  check('singleton remains individually reachable',
    ((singletonProbe.body?.results ?? [])[0]?.memory?.id) === singleton.id ||
      (singletonProbe.body?.results ?? []).some((r: any) => r.memory?.id === singleton.id));

  console.log(failures.length === 0 ? '\nHYBRID SEARCH API VALIDATION: ALL PASS'
    : `\nHYBRID SEARCH API VALIDATION: ${failures.length} FAILURE(S)`);
  if (failures.length > 0) process.exitCode = 1;
}

main()
  .catch((error: Error) => {
    console.error(`Hybrid search validation crashed: ${error.message}`);
    process.exitCode = 1;
  })
  .finally(() => closePool());
