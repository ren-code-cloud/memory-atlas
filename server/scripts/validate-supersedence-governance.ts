/**
 * PHASE 13 REMEDIATION — HUMAN-ONLY SUPERSEDENCE GOVERNANCE.
 *
 * Pure application-level tests over a scripted store. Proves that the
 * transactional supersedence flip accepts ONLY human origin, rejects
 * ai_suggested/system origins before any write, never leaves partial
 * mutations, and leaves non-supersedence AI relationships untouched.
 *
 *Governance acceptance criteria (Meta-prompt §26):
 *   AI suggested supersedence -> REJECTED -> predecessor stays active
 *   Human supersedence        -> APPROVED -> predecessor becomes superseded
 */
import type { Memory, MemoryRelationship, Project } from '../../src/domain';
import type { MemoryAtlasStore } from '../src/application/ports';
import { ForbiddenError, ConflictError } from '../src/application/errors';
import { LifecycleService } from '../src/application/services/lifecycleService';

const failures: string[] = [];

function check(label: string, ok: boolean, detail?: string): void {
  console.log(`[${ok ? 'PASS' : 'FAIL'}] ${label}${!ok && detail ? ` — ${detail}` : ''}`);
  if (!ok) failures.push(label);
}

function iso(minutesOffset = 0): string {
  return new Date(Date.now() + minutesOffset * 60_000).toISOString();
}

interface DateFields { createdAt: string; updatedAt: string }

function memory(id: string, over: Partial<Memory> & DateFields): Memory {
  return {
    id,
    type: 'decision',
    scope: 'global',
    projectId: null,
    featureIds: [],
    title: `Memory ${id.slice(0, 8)}`,
    content: 'Decision content for supersedence governance testing.',
    summary: 'Supersedence governance fixture.',
    importance: 'medium',
    confidence: 0.9,
    status: 'active',
    origin: 'ai_extraction',
    tags: [],
    sources: [],
    ...over,
  } as Memory;
}

function relationship(
  origin: MemoryRelationship['origin'],
  over: Partial<MemoryRelationship> = {},
): MemoryRelationship {
  return {
    id: '00000000-0000-7000-8000-000000000001',
    type: 'supersedes',
    sourceMemoryId: '22222222-2222-7222-8222-222222222222', // successor
    targetMemoryId: '11111111-1111-7111-8111-111111111111', // predecessor
    origin,
    confidence: 1,
    createdAt: iso(0),
    ...over,
  };
}

/**
 * Scripted store that records EVERY attempted mutation. The Canon is the
 * required acceptance probe: nothing may change unless a human origin
 * explicitly authorized it.
 */
function makeStore(predecessorStatus: Memory['status']): {
  store: MemoryAtlasStore;
  mutations: string[];
  memoryStatuses: Map<string, Memory['status']>;
  relationshipCount: () => number;
} {
  const mutations: string[] = [];
  const statuses = new Map<string, Memory['status']>([
    ['11111111-1111-7111-8111-111111111111', predecessorStatus],
    ['22222222-2222-7222-8222-222222222222', 'active'],
  ]);
  const relationships = new Set<string>();
  const trap = (name: string) => (...args: unknown[]) => {
    mutations.push(name);
    throw new Error(`MUTATION TRAP reached: ${name} ${JSON.stringify(args[0] ?? '')}`);
  };
  const store = {
    memories: {
      getById: async (id: string): Promise<Memory | null> =>
        statuses.has(id) ? memory(id, { createdAt: iso(-1), updatedAt: iso(-1), status: statuses.get(id)! }) : null,
      setLifecycleStatus: trap('memories.setLifecycleStatus'),
      save: trap('memories.save'),
      searchLexical: async () => [],
    },
    relationships: {
      create: async (rel: MemoryRelationship) => {
        mutations.push('relationships.create');
        if (relationships.has(`${rel.sourceMemoryId}:${rel.targetMemoryId}:${rel.type}`)) {
          throw new Error('duplicate key value violates unique constraint');
        }
        relationships.add(`${rel.sourceMemoryId}:${rel.targetMemoryId}:${rel.type}`);
      },
      listForMemory: async () => ({ outgoing: [], incoming: [] }),
      listAll: async () => [],
    },
    supersedence: {
      applySupersedence: async (rel: MemoryRelationship, predecessorId: string) => {
        mutations.push('supersedence.applySupersedence');
        if (statuses.get(predecessorId) !== 'active') {
          throw new Error(`Predecessor ${predecessorId} is not active; supersedence rejected`);
        }
        if (relationships.has(`${rel.sourceMemoryId}:${rel.targetMemoryId}:${rel.type}`)) {
          throw new Error('duplicate key value violates unique constraint');
        }
        relationships.add(`${rel.sourceMemoryId}:${rel.targetMemoryId}:${rel.type}`);
        statuses.set(predecessorId, 'superseded');
      },
    },
    projects: { getById: async (): Promise<Project | null> => null },
  } as unknown as MemoryAtlasStore;
  return {
    store,
    mutations,
    memoryStatuses: statuses,
    relationshipCount: () => relationships.size,
  };
}

const PREDECESSOR = '11111111-1111-7111-8111-111111111111';

async function main(): Promise<void> {
  console.log('--- Test A: human supersedence succeeds ---');
  {
    const { store, memoryStatuses, relationshipCount, mutations } = makeStore('active');
    const service = new LifecycleService(store);
    await service.applySupersedence(relationship('human'));
    check('A: relationship created through the transactional path', relationshipCount() === 1, `${relationshipCount()}`);
    check('A: predecessor flips to superseded', memoryStatuses.get(PREDECESSOR) === 'superseded');
    check('A: exactly one canonical mutation chain (insert + flip)',
      mutations.filter((m) => m === 'supersedence.applySupersedence').length === 1);
  }

  console.log('--- Test B: ai_suggested supersedence is rejected ---');
  {
    const { store, memoryStatuses, relationshipCount, mutations } = makeStore('active');
    const service = new LifecycleService(store);
    let rejected = false;
    try {
      await service.applySupersedence(relationship('ai_suggested'));
    } catch (error) {
      rejected = error instanceof ForbiddenError;
    }
    check('B: ai_suggested supersedence rejected with ForbiddenError', rejected);
    check('B: predecessor remains active', memoryStatuses.get(PREDECESSOR) === 'active');
    check('B: no canonical relationship created', relationshipCount() === 0);
    check('B: rejected BEFORE any write (mutation traps never fired)',
      mutations.length === 0, mutations.join(','));
  }

  console.log('--- Test C: system supersedence is rejected ---');
  {
    const { store, memoryStatuses, relationshipCount, mutations } = makeStore('active');
    const service = new LifecycleService(store);
    let rejected = false;
    try {
      await service.applySupersedence(relationship('system'));
    } catch (error) {
      rejected = error instanceof ForbiddenError;
    }
    check('C: system supersedence rejected with ForbiddenError', rejected);
    check('C: predecessor remains active', memoryStatuses.get(PREDECESSOR) === 'active');
    check('C: no canonical relationship created', relationshipCount() === 0);
    check('C: no write reached the store', mutations.length === 0);
  }

  console.log('--- Test D: no partial mutation on rejection (atomicity) ---');
  {
    // Prove the rejection is atomic even when the store would succeed:
    // the guard fires before getById, so no method on the store is touched.
    const { store, mutations, relationshipCount } = makeStore('active');
    const service = new LifecycleService(store);
    try {
      await service.applySupersedence(relationship('system', { targetMemoryId: 'nonexistent' }));
    } catch (error) {
      check('D: rejection takes precedence over unknown targets', error instanceof ForbiddenError);
    }
    check('D: store untouched after rejection (relationship count unchanged)', relationshipCount() === 0);
    check('D: store untouched after rejection (no writes attempted)', mutations.length === 0);
  }

  console.log('--- Test E: non-supersedence ai_suggested relationships remain compatible ---');
  {
    const { store, mutations } = makeStore('active');
    const service = new LifecycleService(store);
    // applySupersedence is only called for supersedes; other types flow through
    // store.relationships.create (route b). Exercise the compat contract by
    // calling applySupersedence with a wrong type and proving the existing
    // ConflictError (NOT the new origin guard) is preserved.
    let wrongType = false;
    try {
      await service.applySupersedence(relationship('ai_suggested', { type: 'contradicts' }));
    } catch (error) {
      wrongType = error instanceof ConflictError && !error.message.includes('human');
    }
    check('E: non-supersedes type keeps its existing ConflictError contract', wrongType);
    check('E: no writes attempted', mutations.length === 0);
  }

  console.log('--- Test F: inactive predecessor stays rejected for human origin too ---');
  {
    const { store, relationshipCount, memoryStatuses } = makeStore('archived');
    const service = new LifecycleService(store);
    let rejected = false;
    try {
      await service.applySupersedence(relationship('human'));
    } catch { rejected = true; }
    check('F: supersedence of a non-active predecessor is still rejected', rejected);
    check('F: predecessor status unchanged', memoryStatuses.get(PREDECESSOR) === 'archived');
    check('F: no canonical relationship created', relationshipCount() === 0);
  }

  console.log('--- Test G: HTTP route guard via createApiServer (in-process) ---');
  {
    const { createApiServer } = await import('../src/api/httpServer');
    const { MockExtractionProvider } = await import('../src/infrastructure/llm/mockProvider');
    const { MockEmbeddingProvider } = await import('../src/infrastructure/llm/mockEmbeddingProvider');
    const { store, relationshipCount, memoryStatuses } = makeStore('active');
    const coreStore = store as MemoryAtlasStore & {
      sessions: MemoryAtlasStore['sessions'];
      rawRecords: MemoryAtlasStore['rawRecords'];
    };
    const app = createApiServer(
      {
        ...coreStore,
        sessions: {
          getById: async () => null,
          create: async () => undefined,
          createWithRecords: async () => undefined,
          setUnderstandingStatus: async () => undefined,
          listByProject: async () => [],
          listRecent: async () => [],
        },
        rawRecords: { listBySession: async () => [], createMany: async () => undefined },
      } as unknown as MemoryAtlasStore,
      new MockExtractionProvider(),
      { provider: new MockEmbeddingProvider(), repository: {} as never },
      undefined,
      undefined,
      undefined,
      undefined,
    );
    const server = app.listen(0);
    await new Promise<void>((resolve) => server.once('listening', resolve));
    const address = server.address() as { port: number };
    const base = `http://127.0.0.1:${address.port}`;
    try {
      const aiResponse = await fetch(`${base}/api/relationships`, {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify(relationship('ai_suggested')),
      });
      check('G: POST ai_suggested supersedes -> 403 forbidden', aiResponse.status === 403, `status=${aiResponse.status}`);
      const body = (await aiResponse.json()) as { error?: string };
      check('G: rejection is an explicit forbidden envelope', body.error === 'forbidden');
      check('G: predecessor remains active after API rejection', memoryStatuses.get(PREDECESSOR) === 'active');
      check('G: no canonical relationship after API rejection', relationshipCount() === 0);

      const humanResponse = await fetch(`${base}/api/relationships`, {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify(relationship('human')),
      });
      check('G: POST human supersedes -> 201 created', humanResponse.status === 201, `status=${humanResponse.status}`);
      check('G: predecessor superseded after human API call', memoryStatuses.get(PREDECESSOR) === 'superseded');
      check('G: canonical relationship created for human origin', relationshipCount() === 1);
    } finally {
      server.close();
    }
  }

  console.log(failures.length === 0
    ? '\nSUPERSEDENCE GOVERNANCE VALIDATION: ALL PASS'
    : `\nSUPERSEDENCE GOVERNANCE VALIDATION: ${failures.length} FAILURE(S)`);
  if (failures.length > 0) process.exitCode = 1;
}

main().catch((error: Error) => {
  console.error(`Supersedence governance validation crashed: ${error.message}`);
  process.exitCode = 1;
});
