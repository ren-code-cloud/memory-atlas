import { once } from 'node:events';
import type { Server } from 'node:http';
import type {
  MemoryAtlasStore,
  MemoryEmbeddingRepository,
  MemoryEmbeddingRecord,
} from '../src/application/ports';
import { createApiServer } from '../src/api/httpServer';
import { apiRuntimeConfigFromEnv } from '../src/api/runtimeConfig';
import { agentChildEnvironment } from '../src/agent-capture/canonical/childEnvironment';
import { assertQueryKeys, parseDecision, parseMemory, parseSearch, parseSessionLimit } from '../src/api/requestValidation';
import { MemoryHybridSearchService } from '../src/application/services/memoryHybridSearchService';
import { MemoryQueryService } from '../src/application/services/memoryQueryService';
import { SessionIngestionService } from '../src/application/services/sessionIngestionService';
import { MemoryDecisionService } from '../src/application/services/memoryDecisionService';
import { MemoryExtractionService } from '../src/application/services/memoryExtractionService';
import { lookupRelatedMemories } from '../src/application/services/qualificationService';
import { lookupCanonicalRelated } from '../src/application/services/relationshipService';
import type { MemoryDecisionRecord } from '../src/application/ports';
import { ApplicabilityService } from '../src/application/services/applicabilityService';
import type { Memory } from '../../src/domain';
import { MockApplicabilityProvider } from '../src/infrastructure/llm/mockApplicabilityProvider';
import { MockEmbeddingProvider } from '../src/infrastructure/llm/mockEmbeddingProvider';
import { MockExtractionProvider } from '../src/infrastructure/llm/mockProvider';
import { MockSessionUnderstandingProvider } from '../src/infrastructure/llm/mockSessionUnderstandingProvider';
import { configFromEnv } from '../src/infrastructure/llm/openAiCompatibleProvider';
import { embeddingConfigFromEnv } from '../src/infrastructure/llm/openAiCompatibleEmbeddingProvider';
import { opencodeUnderstandingConfigFromEnv } from '../src/infrastructure/llm/opencodeCliUnderstandingProvider';
import { selectEmbeddingProvider } from '../src/infrastructure/llm/selectEmbeddingProvider';
import { selectSessionUnderstandingProvider } from '../src/infrastructure/llm/selectUnderstandingProvider';

const failures: string[] = [];
let passed = 0;

function check(label: string, ok: boolean): void {
  if (ok) {
    passed += 1;
    console.log(`[PASS] ${label}`);
  } else {
    failures.push(label);
    console.log(`[FAIL] ${label}`);
  }
}

async function main(): Promise<void> {
  const defaultConfig = apiRuntimeConfigFromEnv({});
  check('API defaults to loopback and port 4310', defaultConfig.host === '127.0.0.1' && defaultConfig.port === 4310);
  check('non-loopback binding without token is rejected', throws(() => apiRuntimeConfigFromEnv({ API_HOST: '0.0.0.0' })));
  check('invalid API port is rejected', throws(() => apiRuntimeConfigFromEnv({ API_PORT: '0' })));
  check('non-loopback binding with token is accepted', apiRuntimeConfigFromEnv({ API_HOST: '0.0.0.0', API_TOKEN: 'test-token' }).token === 'test-token');
  check('invalid provider URL is rejected', throws(() => configFromEnv({ OPENAI_BASE_URL: 'not-a-url' })));
  check('provider URLs with embedded credentials are rejected', throws(() => configFromEnv({ OPENAI_BASE_URL: 'https://user:pass@example.test/v1' })));
  check('invalid provider timeout is rejected', throws(() => embeddingConfigFromEnv({ LLM_TIMEOUT_MS: '0' })));
  check('non-schema embedding dimensions are rejected', throws(() => embeddingConfigFromEnv({ EMBEDDING_DIM: '1024' })));
  check('blank CLI command is rejected', throws(() => opencodeUnderstandingConfigFromEnv({ OPENCODE_COMMAND: '  ' })));
  check('unknown embedding provider is rejected', throws(() => selectEmbeddingProvider({ EMBEDDING_PROVIDER: 'unknown' })));
  check('unknown understanding provider is rejected', throws(() => selectSessionUnderstandingProvider({ UNDERSTANDING_PROVIDER: 'unknown' })));

  const childEnv = agentChildEnvironment({
    PATH: 'test-path',
    HOME: 'test-home',
    DATABASE_URL: 'postgres://secret',
    OPENAI_API_KEY: 'secret-key',
    STUB_ARGV_OUT: 'test-output',
  });
  check('child environment retains required runtime variables', childEnv.PATH === 'test-path' && childEnv.HOME === 'test-home');
  check('child environment excludes unrelated secrets', childEnv.DATABASE_URL === undefined && childEnv.OPENAI_API_KEY === undefined);
  check('child environment retains test harness paths', childEnv.STUB_ARGV_OUT === 'test-output');

  check('malformed memory body is rejected at the boundary', throws(() => parseMemory({})));
  check('unknown memory fields are rejected', throws(() => parseMemory({ rogue: true })));
  check('malformed search enum is rejected', throws(() => parseSearch({ query: 'x', corpus: 'other' })));
  check('overlong decision candidate id is rejected', throws(() => parseDecision({ candidateId: 'x'.repeat(65), decision: 'rejected' })));
  check('unknown query parameters are rejected', throws(() => assertQueryKeys({ rogue: 'x' }, ['limit'])));
  check('duplicated query parameters are rejected', throws(() => parseSessionLimit(['1', '2'])));

  const queryStore = fakeStore();
  const projectA = '01a03c8c-0000-7000-8000-000000000004';
  const projectB = '01a03c8c-0000-7000-8000-000000000005';
  const memoryA = memoryFixture('01a03c8c-0000-7000-8000-000000000006', projectA);
  const memoryB = memoryFixture('01a03c8c-0000-7000-8000-000000000007', projectB);
  queryStore.memories.listByTag = async () => [memoryA, memoryB];
  const filtered = await new MemoryQueryService(queryStore).listMemories({ projectId: projectA, tag: 'shared' });
  check('tag plus project filter cannot cross project boundaries', filtered.length === 1 && filtered[0].id === memoryA.id);
  const archivedMemory = { ...memoryA, id: '01a03c8c-0000-7000-8000-00000000000f', status: 'archived' as const };
  queryStore.memories.listByProject = async (id: string | null) => id !== null ? [memoryA, archivedMemory] : [];
  const graph = await new MemoryQueryService(queryStore).getGraph();
  check('graph defaults to active canonical memories only', graph.memories.length === 1 && graph.memories[0].status === 'active');
  const lookupStore = fakeStore();
  let qualificationFilter: Record<string, unknown> | undefined;
  lookupStore.memories.searchLexical = async (_query, filter) => {
    qualificationFilter = filter as unknown as Record<string, unknown>;
    return [];
  };
  await lookupRelatedMemories(lookupStore, 'Shared knowledge', 'Shared summary', projectA);
  check('qualification lookup stays inside the session project and canonical corpus',
    qualificationFilter?.projectId === projectA && qualificationFilter?.corpus === 'canonical' &&
      JSON.stringify(qualificationFilter?.statuses) === JSON.stringify(['active']));
  let relationshipFilter: Record<string, unknown> | undefined;
  lookupStore.memories.searchLexical = async (_query, filter) => {
    relationshipFilter = filter as unknown as Record<string, unknown>;
    return [];
  };
  await lookupCanonicalRelated(lookupStore, 'Shared knowledge', 'Shared summary', projectA);
  check('relationship lookup stays inside the session project and canonical corpus',
    relationshipFilter?.projectId === projectA && relationshipFilter?.corpus === 'canonical' &&
      JSON.stringify(relationshipFilter?.statuses) === JSON.stringify(['active']));

  let semanticCorpus: unknown;
  const hybridStore = fakeStore();
  hybridStore.memories.searchLexical = async () => [];
  const retrieval = {
    providerIdentity: () => ({ provider: 'mock', model: 'mock' }),
    search: async (request: { query: string; corpus?: string }) => {
      semanticCorpus = request.corpus;
      return { query: request.query, results: [], meta: { count: 0, embeddedMemories: 0, provider: 'mock', model: 'mock', durationMs: 0 } };
    },
  };
  await new MemoryHybridSearchService(hybridStore, retrieval as never, { minSimilarity: 0.3 }).search({ query: 'x', corpus: 'fixture' });
  check('hybrid semantic leg preserves the corpus filter', semanticCorpus === 'fixture');

  const ingestionStore = fakeStore();
  let atomicSessionWrites = 0;
  ingestionStore.sessions.createWithRecords = async () => { atomicSessionWrites += 1; };
  const ingestion = new SessionIngestionService(ingestionStore);
  const ingestionSessionId = '01a03c8c-0000-7000-8000-000000000009';
  await ingestion.ingest({
    session: {
      id: ingestionSessionId,
      projectId: '01a03c8c-0000-7000-8000-000000000003',
      title: 'Atomic session fixture',
      kind: 'coding_agent',
      startedAt: new Date().toISOString(),
      understandingStatus: 'pending',
    },
    records: [{
      id: '01a03c8c-0000-7000-8000-00000000000a',
      sessionId: ingestionSessionId,
      sequence: 0,
      kind: 'message',
      author: 'human',
      content: 'Evidence',
      occurredAt: new Date().toISOString(),
    }],
  });
  check('session ingestion uses the atomic session+records seam', atomicSessionWrites === 1);

  const decisionStore = fakeStore();
  const decisionSessionId = '01a03c8c-0000-7000-8000-00000000000b';
  const decisionRecordId = '01a03c8c-0000-7000-8000-00000000000c';
  const decisionProjectId = '01a03c8c-0000-7000-8000-000000000003';
  const decisionSession = {
    id: decisionSessionId,
    projectId: decisionProjectId,
    title: 'Decision fixture',
    kind: 'coding_agent' as const,
    startedAt: new Date().toISOString(),
    understandingStatus: 'understood' as const,
  };
  const decisionRecord = {
    id: decisionRecordId,
    sessionId: decisionSessionId,
    sequence: 0,
    kind: 'message' as const,
    author: 'human' as const,
    content: 'Evidence for the approved Memory.',
    occurredAt: new Date().toISOString(),
  };
  decisionStore.sessions.getById = async (id: string) => id === decisionSessionId ? decisionSession : null;
  decisionStore.rawRecords.listBySession = async (id: string) => id === decisionSessionId ? [decisionRecord] : [];
  const decisionRows: MemoryDecisionRecord[] = [];
  const decisionRepository = {
    insert: async (record: MemoryDecisionRecord) => { decisionRows.push(record); },
    listForSession: async () => decisionRows,
    listForExternalRef: async (externalRef: string) => decisionRows.filter((row) => row.externalRef === externalRef),
  };
  let atomicApprovalWrites = 0;
  const approvedMemories = new Map<string, Memory>();
  decisionStore.memories.saveWithDecision = async (memory, decision) => {
    atomicApprovalWrites += 1;
    approvedMemories.set(memory.id, memory);
    decisionRows.push(decision);
    return decision;
  };
  decisionStore.memories.getById = async (id: string) => approvedMemories.get(id) ?? null;
  const decisionService = new MemoryDecisionService(
    decisionStore,
    decisionRepository,
    new MemoryExtractionService(decisionStore),
  );
  const decisionProposal = memoryFixture('01a03c8c-0000-7000-8000-00000000000d', decisionProjectId);
  decisionProposal.origin = 'ai_extraction';
  decisionProposal.sources = [{ id: '01a03c8c-0000-7000-8000-00000000000e', kind: 'raw_record', role: 'primary', sessionId: decisionSessionId, recordId: decisionRecordId }];
  const approved = await decisionService.decide(decisionSessionId, {
    candidateId: 'phase10-approved', decision: 'approved', proposal: decisionProposal,
  });
  check('approval uses one atomic Memory+decision writer', approved.memory?.id === decisionProposal.id && atomicApprovalWrites === 1 && decisionRows.length === 1);
  const repeatedApproval = await decisionService.decide(decisionSessionId, {
    candidateId: 'phase10-approved', decision: 'approved', proposal: decisionProposal,
  });
  check('approval retries reuse the committed Memory', repeatedApproval.memory?.id === decisionProposal.id && atomicApprovalWrites === 1 && decisionRows.length === 1);
  const rejected = await decisionService.decide(decisionSessionId, { candidateId: 'phase10-rejected', decision: 'rejected' });
  check('rejection remains audit-only', rejected.memory === undefined && atomicApprovalWrites === 1 && decisionRows.length === 2);
  const repeatedRejection = await decisionService.decide(decisionSessionId, { candidateId: 'phase10-rejected', decision: 'rejected' });
  check('rejection retries are idempotent', repeatedRejection.decision.id === rejected.decision.id && decisionRows.length === 2);
  const wrongProjectProposal = { ...decisionProposal, id: '01a03c8c-0000-7000-8000-000000000010', projectId: projectB };
  check('approval rejects a proposal from another project', await rejects(() => decisionService.decide(decisionSessionId, {
    candidateId: 'phase10-wrong-project', decision: 'approved', proposal: wrongProjectProposal,
  })) && atomicApprovalWrites === 1 && decisionRows.length === 2);
  const wrongEvidenceProposal = {
    ...decisionProposal,
    id: '01a03c8c-0000-7000-8000-000000000011',
    sources: [{ id: '01a03c8c-0000-7000-8000-000000000012', kind: 'raw_record' as const, role: 'primary' as const, sessionId: '01a03c8c-0000-7000-8000-000000000013', recordId: decisionRecordId }],
  };
  check('approval rejects evidence outside the decision session', await rejects(() => decisionService.decide(decisionSessionId, {
    candidateId: 'phase10-wrong-evidence', decision: 'approved', proposal: wrongEvidenceProposal,
  })) && atomicApprovalWrites === 1 && decisionRows.length === 2);

  const store = fakeStore();
  const embeddings: MemoryEmbeddingRepository = {
    upsert: async (_record: MemoryEmbeddingRecord) => undefined,
    findByIdentity: async () => null,
    searchSimilar: async () => [],
    getStats: async () => ({ embeddedMemories: 0 }),
    listMemoriesMissingEmbedding: async () => [],
    listAllMemoryIds: async () => [],
  };
  const app = createApiServer(
    store,
    new MockExtractionProvider(),
    { provider: new MockEmbeddingProvider(), repository: embeddings },
    new MockSessionUnderstandingProvider(),
    new ApplicabilityService(new MockApplicabilityProvider()),
  );
  const { base, server } = await listen(app);
  try {
    const health = await fetch(`${base}/health`);
    check('health endpoint remains available', health.status === 200 &&
      health.headers.get('x-content-type-options') === 'nosniff' &&
      health.headers.get('cache-control') === 'no-store');
    const malformed = await fetch(`${base}/api/projects`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: '{"id":',
    });
    const malformedBody = await malformed.json() as { error?: string };
    check('malformed JSON maps to a safe 400', malformed.status === 400 && malformedBody.error === 'malformed_json');
    const oversized = await fetch(`${base}/api/projects`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ padding: 'x'.repeat(2 * 1024 * 1024) }),
    });
    check('oversized JSON maps to a safe 413', oversized.status === 413 &&
      (await oversized.json() as { error?: string }).error === 'payload_too_large');
    const unknown = await fetch(`${base}/api/not-a-route`);
    check('unknown API route returns JSON 404', unknown.status === 404 && (await unknown.json() as { error?: string }).error === 'not_found');
    const blocked = await fetch(`${base}/api/memories`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({
        id: '01a03c8c-0000-7000-8000-000000000001',
        type: 'decision', scope: 'global', projectId: null, featureIds: [],
        title: 'AI proposal', content: 'AI proposal', summary: 'AI proposal',
        importance: 'medium', confidence: 0.9, status: 'active', origin: 'ai_extraction',
        sources: [{ id: '01a03c8c-0000-7000-8000-000000000002', kind: 'human_entry', role: 'primary' }],
        tags: [], createdAt: new Date().toISOString(), updatedAt: new Date().toISOString(),
      }),
    });
    check('legacy AI Memory creation is blocked', blocked.status === 403);
  } finally {
    await closeServer(server);
  }

  const protectedApp = createApiServer(
    fakeStore(),
    new MockExtractionProvider(),
    { provider: new MockEmbeddingProvider(), repository: embeddings },
    new MockSessionUnderstandingProvider(),
    new ApplicabilityService(new MockApplicabilityProvider()),
    'phase10-test-token',
  );
  const { base: protectedBase, server: protectedServer } = await listen(protectedApp);
  try {
    const unauthorized = await fetch(`${protectedBase}/api/projects`);
    check('bearer auth protects API routes', unauthorized.status === 401);
    const wrongToken = await fetch(`${protectedBase}/api/projects`, {
      headers: { authorization: 'Bearer wrong-token' },
    });
    check('invalid bearer token is rejected', wrongToken.status === 401);
    const authorized = await fetch(`${protectedBase}/api/projects`, {
      headers: { authorization: 'Bearer phase10-test-token' },
    });
    check('valid bearer token reaches the route', authorized.status === 200);
    const caseInsensitive = await fetch(`${protectedBase}/api/projects`, {
      headers: { authorization: 'bearer phase10-test-token' },
    });
    check('bearer scheme matching is case-insensitive', caseInsensitive.status === 200);
  } finally {
    await closeServer(protectedServer);
  }

  console.log(`\nPHASE 10 BOUNDARY VALIDATION: ${passed} passed, ${failures.length} failed`);
  if (failures.length > 0) process.exitCode = 1;
}

function throws(action: () => unknown): boolean {
  try {
    action();
    return false;
  } catch {
    return true;
  }
}

async function rejects(action: () => Promise<unknown>): Promise<boolean> {
  try {
    await action();
    return false;
  } catch {
    return true;
  }
}

async function listen(app: ReturnType<typeof createApiServer>): Promise<{ base: string; server: Server }> {
  const server = app.listen(0, '127.0.0.1');
  await once(server, 'listening');
  const address = server.address();
  if (!address || typeof address === 'string') throw new Error('test server did not bind a TCP port');
  return { base: `http://127.0.0.1:${address.port}`, server };
}

async function closeServer(server: Server): Promise<void> {
  await new Promise<void>((resolve, reject) => server.close((error) => error ? reject(error) : resolve()));
}

function memoryFixture(id: string, projectId: string): Memory {
  const now = new Date().toISOString();
  return {
    id,
    type: 'technical_knowledge',
    scope: 'project',
    projectId,
    featureIds: [],
    title: 'Shared knowledge',
    content: 'Shared knowledge content.',
    summary: 'Shared knowledge summary.',
    tags: ['shared'],
    importance: 'medium',
    confidence: 0.9,
    status: 'active',
    origin: 'human',
    sources: [{ id: '01a03c8c-0000-7000-8000-000000000008', kind: 'human_entry', role: 'primary' }],
    createdAt: now,
    updatedAt: now,
  };
}

function fakeStore(): MemoryAtlasStore {
  const project = {
    id: '01a03c8c-0000-7000-8000-000000000003',
    name: 'Phase10 boundary fixture',
    status: 'active' as const,
    createdAt: new Date().toISOString(),
    updatedAt: new Date().toISOString(),
  };
  return {
    projects: {
      create: async () => undefined,
      getById: async () => project,
      list: async () => [project],
    },
    features: { create: async () => undefined, listByProject: async () => [] },
    sessions: {
      create: async () => undefined,
      createWithRecords: async () => undefined,
      setUnderstandingStatus: async () => undefined,
      getById: async () => null,
      listByProject: async () => [],
      listRecent: async () => [],
    },
    rawRecords: { createMany: async () => undefined, listBySession: async () => [] },
    memories: {
      save: async () => undefined,
      getById: async () => null,
      getByIds: async () => [],
      listByProject: async () => [],
      listByTag: async () => [],
      listBySession: async () => [],
      setLifecycleStatus: async () => undefined,
      searchLexical: async () => [],
    },
    relationships: {
      create: async () => undefined,
      listForMemory: async () => ({ outgoing: [], incoming: [] }),
      listAll: async () => [],
    },
    supersedence: { applySupersedence: async () => undefined },
  };
}

void main().catch((error: Error) => {
  console.error(`Phase 10 boundary validation crashed: ${error.message}`);
  process.exitCode = 1;
});
