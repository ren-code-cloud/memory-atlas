/** Live API validation. Start the API before running this script. */
import { generateUuid7 } from '../src/infrastructure/uuid7';

const failures: string[] = [];

const BASE = process.env.API_BASE ?? 'http://localhost:4310';

function check(label: string, ok: boolean, detail?: string): void {
  console.log(`[${ok ? 'PASS' : 'FAIL'}] ${label}${!ok && detail ? ` â€” ${detail}` : ''}`);
  if (!ok) failures.push(label);
}

interface ApiResponse {
  status: number;
  body: any;
}

async function call(
  method: string,
  path: string,
  body?: unknown,
): Promise<ApiResponse> {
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

function iso(offsetMinutes = 0): string {
  return new Date(Date.now() + offsetMinutes * 60_000).toISOString();
}

async function main(): Promise<void> {
  // Health & liveness.
  const health = await call('GET', '/health');
  check('GET /health -> 200', health.status === 200);

  // Projects.
  const projectId = generateUuid7();
  const createdProject = await call('POST', '/api/projects', {
    id: projectId, name: 'Phase4 API Project', status: 'active',
    createdAt: iso(), updatedAt: iso(),
  });
  check('POST /api/projects -> 201', createdProject.status === 201);
  await call('POST', '/api/features', {
    id: generateUuid7(), projectId, name: 'Export', status: 'active',
  });
  const unknownProject = await call('GET', `/api/projects/${generateUuid7()}`);
  check('GET unknown project -> 404', unknownProject.status === 404);
  check('404 error envelope shape', unknownProject.body?.error === 'not_found');
  const malformedId = await call('GET', '/api/projects/does-not-exist');
  check('GET malformed id -> 400 malformed_identifier',
    malformedId.status === 400 && malformedId.body?.error === 'malformed_identifier');

  // Session ingestion over HTTP.
  const sessionId = generateUuid7();
  const records = [
    { id: generateUuid7(), sessionId, sequence: 0, kind: 'message', author: 'human',
      content: 'Vector search feels slow on large corpora.', occurredAt: iso(-5) },
    { id: generateUuid7(), sessionId, sequence: 1, kind: 'message', author: 'agent',
      content: 'We should pre-filter by tag before reranking.', occurredAt: iso(-2) },
  ];
  const ingested = await call('POST', '/api/sessions', {
    session: {
      id: sessionId, projectId, title: 'Retrieval performance session',
      kind: 'coding_agent', startedAt: iso(-10), endedAt: iso(),
      understandingStatus: 'pending', originTool: 'phase4-api-test',
    },
    records,
  });
  check('POST /api/sessions -> 201', ingested.status === 201);

  const badSession = await call('POST', '/api/sessions', {
    session: {
      id: generateUuid7(), projectId, title: '', kind: 'chat',
      startedAt: iso(-10), understandingStatus: 'pending',
    },
    records: [],
  });
  check('invalid session -> 400 validation_failed', badSession.status === 400 &&
    badSession.body?.error === 'validation_failed');

  const fetched = await call('GET', `/api/sessions/${sessionId}`);
   check('GET /api/sessions/:id returns ordered evidence',
     fetched.status === 200 && fetched.body?.records?.length === 2 &&
       fetched.body.records[0].sequence < fetched.body.records[1].sequence);
   const reconstructed = await call('GET', `/api/sessions/${sessionId}/reconstruction`);
   check('GET /api/sessions/:id/reconstruction returns readable ordered layers',
     reconstructed.status === 200 &&
     reconstructed.body?.entries?.length === 2 &&
     reconstructed.body?.counts?.conversation === 2 &&
     reconstructed.body?.entries?.[0]?.speaker === 'User' &&
     reconstructed.body?.entries?.[1]?.speaker === 'Agent');

   const understood = await call('POST', `/api/sessions/${sessionId}/understanding`,
    { status: 'understood', summary: 'Agreed on tag pre-filtering.' });
  check('understanding transition -> 200 understood', understood.status === 200 &&
    understood.body?.understandingStatus === 'understood');
  const reUnderstand = await call('POST', `/api/sessions/${sessionId}/understanding`,
    { status: 'understood' });
  check('terminal understanding is immutable -> 409', reUnderstand.status === 409);

  // Memory extraction approval over HTTP.
  const memoryId = generateUuid7();
  const extraction = await call('POST', '/api/memories', {
    id: memoryId,
    type: 'decision',
    scope: 'project',
    projectId,
    featureIds: [],
    title: 'Pre-filter retrieval by tag before reranking',
    content: 'Hybrid retrieval narrows candidates via normalized tags before vector reranking.',
    summary: 'Tag pre-filtering decision.',
    importance: 'high',
    confidence: 0.93,
     status: 'active',
     origin: 'human',
     tags: ['RBAC', ' rbac ', 'Retrieval'],
    sources: [{
      id: generateUuid7(), kind: 'raw_record', role: 'primary',
      sessionId, recordId: records[1].id,
    }],
    createdAt: iso(), updatedAt: iso(),
  });
  check('POST /api/memories -> 201 with normalized tags',
    extraction.status === 201 &&
      JSON.stringify(extraction.body?.tags) === JSON.stringify(['rbac', 'retrieval']));

  const badMemory = await call('POST', '/api/memories', {
    id: generateUuid7(), type: 'decision', scope: 'project', projectId,
    featureIds: [], title: 'No provenance', content: 'content', summary: 'summary',
     importance: 'low', confidence: 0.9, status: 'active', origin: 'human', tags: [],
     sources: [], createdAt: iso(), updatedAt: iso(),
  });
  check('memory without sources -> 422', badMemory.status === 422);

  const danglingProvenance = await call('POST', '/api/memories', {
    id: generateUuid7(), type: 'lesson', scope: 'global', projectId: null,
    featureIds: [], title: 'Dangling source', content: 'c', summary: 's',
     importance: 'low', confidence: 0.5, status: 'active', origin: 'human', tags: [],
    sources: [{ id: generateUuid7(), kind: 'raw_record', role: 'primary',
      sessionId, recordId: generateUuid7() }],
    createdAt: iso(), updatedAt: iso(),
  });
  check('dangling provenance -> 400 validation', danglingProvenance.status === 400);

  // Queries.
  const byId = await call('GET', `/api/memories/${memoryId}`);
  check('GET /api/memories/:id round-trips aggregate', byId.status === 200 && byId.body?.id === memoryId);
  const tagged = await call('GET', `/api/memories?tag=retrieval&projectId=${projectId}`);
  check('tag+project query finds the memory', tagged.status === 200 &&
    (tagged.body as unknown[]).some((m) => (m as { id: string }).id === memoryId));
  const missing = await call('GET', '/api/memories/' + generateUuid7());
  check('GET unknown memory -> 404', missing.status === 404);

  // Lifecycle over HTTP.
  const archived = await call('POST', `/api/memories/${memoryId}/lifecycle`,
    { to: 'archived', actor: 'human' });
  check('lifecycle active->archived -> 200', archived.status === 200 && archived.body?.status === 'archived');
  const illegalRestore = await call('POST', `/api/memories/${memoryId}/lifecycle`,
    { to: 'superseded', actor: 'human' });
  check('archived->superseded rejected -> 422', illegalRestore.status === 422);
  const aiRestore = await call('POST', `/api/memories/${memoryId}/lifecycle`,
    { to: 'active', actor: 'ai' });
  check('ai restore rejected at the API boundary -> 400', aiRestore.status === 400);
  const humanRestore = await call('POST', `/api/memories/${memoryId}/lifecycle`,
    { to: 'active', actor: 'human' });
  check('human restore allowed -> 200', humanRestore.status === 200 && humanRestore.body?.status === 'active');

  // Supersedence over HTTP.
  const successorId = generateUuid7();
  await call('POST', '/api/memories', {
    id: successorId, type: 'decision', scope: 'project', projectId, featureIds: [],
    title: 'Use ANN index before reranking', content: 'Refined retrieval decision.',
    summary: 'ANN-first retrieval.', importance: 'high', confidence: 0.95,
     status: 'active', origin: 'human', tags: ['retrieval'],
    sources: [{ id: generateUuid7(), kind: 'raw_record', role: 'primary',
      sessionId, recordId: records[0].id }],
    createdAt: iso(), updatedAt: iso(),
  });
  const supersedence = await call('POST', '/api/relationships', {
    id: generateUuid7(), type: 'supersedes',
    sourceMemoryId: successorId, targetMemoryId: memoryId,
    origin: 'human', confidence: 1, createdAt: iso(),
  });
  check('supersedence relationship -> 201', supersedence.status === 201);
  const supersededState = await call('GET', `/api/memories/${memoryId}`);
  check('predecessor atomically flipped to superseded',
    supersededState.body?.status === 'superseded');
  const doubleSupersede = await call('POST', '/api/relationships', {
    id: generateUuid7(), type: 'supersedes',
    sourceMemoryId: memoryId, targetMemoryId: successorId,
    origin: 'human', confidence: 1, createdAt: iso(),
  });
  check('second supersedence of non-active predecessor -> 409', doubleSupersede.status === 409);

  // Graph endpoint.
  const relatedMemoryId = generateUuid7();
  await call('POST', '/api/memories', {
    id: relatedMemoryId, type: 'lesson', scope: 'project', projectId, featureIds: [],
    title: 'Bound retrieval candidates before reranking',
    content: 'Apply the normalized tag filter before vector reranking.',
    summary: 'Bound retrieval candidates.', importance: 'medium', confidence: 0.88,
    status: 'active', origin: 'human', tags: ['retrieval'],
    sources: [{ id: generateUuid7(), kind: 'raw_record', role: 'primary',
      sessionId, recordId: records[1].id }],
    createdAt: iso(), updatedAt: iso(),
  });
  const activeRelationship = await call('POST', '/api/relationships', {
    id: generateUuid7(), type: 'references',
    sourceMemoryId: successorId, targetMemoryId: relatedMemoryId,
    origin: 'human', confidence: 0.9, createdAt: iso(),
  });
  check('active-to-active graph relationship -> 201', activeRelationship.status === 201);
  const graph = await call('GET', '/api/graph');
  check('GET /api/graph returns nodes and edges',
    graph.status === 200 && Array.isArray(graph.body?.memories) && Array.isArray(graph.body?.relationships) &&
      (graph.body.relationships as Array<{ sourceMemoryId: string; targetMemoryId: string }>).some(
        (relationship) => relationship.sourceMemoryId === successorId &&
          relationship.targetMemoryId === relatedMemoryId,
      ) && !(graph.body.relationships as Array<{ sourceMemoryId: string; targetMemoryId: string }>).some(
        (relationship) => relationship.sourceMemoryId === successorId &&
          relationship.targetMemoryId === memoryId,
      ));

  // ---------------------------------------------------------------------
  // AI extraction over HTTP (mock provider via the default selection)
  // ---------------------------------------------------------------------

  const extractionSessionId = generateUuid7();
  const extractRecords = [
    { id: generateUuid7(), sessionId: extractionSessionId, sequence: 0, kind: 'message', author: 'human',
      content: 'The import wizard crashes on files larger than 50MB.', occurredAt: iso(-4) },
    { id: generateUuid7(), sessionId: extractionSessionId, sequence: 1, kind: 'message', author: 'agent',
      content: 'Root cause is full-file buffering; we should stream in chunks instead.', occurredAt: iso(-2) },
  ];
  await call('POST', '/api/sessions', {
    session: {
      id: extractionSessionId, projectId, title: 'Import wizard crash',
      kind: 'coding_agent', startedAt: iso(-8), endedAt: iso(),
      understandingStatus: 'pending', originTool: 'phase5-live',
    },
    records: extractRecords,
  });

  const pendingExtract = await call('POST', `/api/sessions/${extractionSessionId}/extract`);
  check('extract on PENDING session -> 409 (understanding gate)',
    pendingExtract.status === 409);

  await call('POST', `/api/sessions/${extractionSessionId}/understanding`,
    { status: 'understood', summary: 'Streaming chunked imports agreed.' });

  const malformedExtractId = await call('POST', '/api/sessions/not-a-uuid/extract');
  check('extract with malformed session id -> 400', malformedExtractId.status === 400);
  const unknownExtract = await call('POST', `/api/sessions/${generateUuid7()}/extract`);
  check('extract on unknown session -> 404', unknownExtract.status === 404);

  const extractionOutcome = await call('POST', `/api/sessions/${extractionSessionId}/extract`);
  check('POST /api/sessions/:id/extract -> 200 with candidate outcomes',
    extractionOutcome.status === 200 &&
      Array.isArray(extractionOutcome.body?.candidates) &&
      extractionOutcome.body.candidates.length >= 1);
  check('extraction meta exposes provider/model/promptVersion, not raw payloads',
    typeof extractionOutcome.body?.meta?.provider === 'string' &&
      typeof extractionOutcome.body?.meta?.promptVersion === 'string');

  const validCandidates = (extractionOutcome.body?.candidates ?? [])
    .filter((c: { status: string; proposal?: unknown }) => c.status === 'valid' && c.proposal);
  check('candidate outcomes include at least one valid proposal', validCandidates.length >= 1);

  const aiMemory = validCandidates[0].proposal;
  check('AI candidates never persisted by the extraction endpoint',
    (await call('GET', `/api/memories/${aiMemory.id}`)).status === 404);

  // Approval through the governed decision endpoint.
  const approvedAiMemory = await call('POST', `/api/sessions/${extractionSessionId}/decisions`, {
    candidateId: aiMemory.id,
    decision: 'approved',
    actor: 'human',
    proposal: aiMemory,
  });
  check('approval of AI candidate through governed decision endpoint -> 201',
    approvedAiMemory.status === 201 && approvedAiMemory.body?.memory?.origin === 'ai_extraction');

  const storedAi = await call('GET', `/api/memories/${aiMemory.id}`);
  check('approved AI memory durable with origin=ai_extraction + real provenance',
    storedAi.status === 200 && storedAi.body?.origin === 'ai_extraction' &&
      storedAi.body?.sources?.every((s: { recordId?: string }) =>
        extractRecords.some((r) => r.id === s.recordId)));

  // Re-extraction allowed under documented policy (still zero auto-writes).
  const aiCountBefore = ((await call('GET', '/api/graph')).body?.memories ?? [])
    .filter((m: { origin: string }) => m.origin === 'ai_extraction').length;
  const reExtraction = await call('POST', `/api/sessions/${extractionSessionId}/extract`);
  const aiCountAfter = ((await call('GET', '/api/graph')).body?.memories ?? [])
    .filter((m: { origin: string }) => m.origin === 'ai_extraction').length;
  check('re-extraction allowed while human-gated',
    reExtraction.status === 200 && aiCountAfter === aiCountBefore);

  // --- Capture archive observability -----------------------------------------
{
  const list = await call('GET', '/api/sessions?limit=5');
  check('GET /api/sessions -> 200 newest-first archive list',
    list.status === 200 && Array.isArray(list.body) && list.body.length >= 1);
  const first = Array.isArray(list.body) ? list.body[0] : null;
  check('archive entries expose observability fields incl. recordCount',
    first !== null &&
      typeof first.id === 'string' &&
      typeof first.originTool === 'string' &&
      ['pending', 'understood', 'failed'].includes(first.understandingStatus) &&
      Number.isInteger(first.recordCount));
  const badLimit = await call('GET', '/api/sessions?limit=99999');
  check('out-of-range archive limit is rejected at the boundary',
    badLimit.status === 400 && badLimit.body?.error === 'validation_failed');
}
console.log(failures.length === 0 ? '\nLIVE API VALIDATION: ALL PASS'
    : `\nLIVE API VALIDATION: ${failures.length} FAILURE(S)`);
  if (failures.length > 0) process.exitCode = 1;
}

main().catch((error: Error) => {
  console.error(`API unreachable or failed: ${error.message}`);
  process.exitCode = 1;
});

