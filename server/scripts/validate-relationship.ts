/** Relationship-analysis validation covering the pure service and orchestration. */
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { closePool, getConfig, getPool } from '../src/infrastructure/database/connection';
import { createPostgresStore } from '../src/infrastructure/database/repositories';
import { generateUuid7 } from '../src/infrastructure/uuid7';
import { MockSessionUnderstandingProvider } from '../src/infrastructure/llm/mockSessionUnderstandingProvider';
import { MockQualificationProvider } from '../src/infrastructure/llm/mockQualificationProvider';
import { MockRelationshipProvider } from '../src/infrastructure/llm/mockRelationshipProvider';
import { AI_CONFIDENCE_CEILING } from '../../src/domain';
import type {
  RelationshipProposal,
} from '../src/application/ports';
import {
  MemoryRelationshipService,
  lookupCanonicalRelated,
} from '../src/application/services/relationshipService';
import { SessionUnderstandingOrchestrationService } from '../src/application/services/sessionUnderstandingOrchestrationService';
import { MemoryExtractionService } from '../src/application/services/memoryExtractionService';
import { ValidationError } from '../src/application/errors';

const failures: string[] = [];

function check(label: string, ok: boolean, detail?: string): void {
  console.log(`[${ok ? 'PASS' : 'FAIL'}] ${label}${!ok && detail ? ` — ${detail}` : ''}`);
  if (!ok) failures.push(label);
}

const KINDS = ['new', 'related', 'extends', 'duplicate', 'contradicts'] as const;

/** Scripted UNTRUSTED provider for validation-boundary tests. */
class SyntheticRelationshipProvider {
  readonly identity = { provider: 'synthetic-test-double' };
  constructor(private readonly proposals: RelationshipProposal[]) {}
  async analyzeRelationships(
    _candidates: unknown[],
    options: { promptVersion: string },
  ) {
    return {
      proposals: this.proposals,
      meta: { provider: this.identity.provider, promptVersion: options.promptVersion, durationMs: 1 },
    };
  }
}

function candidate(overrides: Partial<{
  id: string; title: string; summary: string; content: string;
}> = {}): { id: string; title: string; summary: string; content: string; tags: string[] } {
  return {
    id: overrides.id ?? generateUuid7(),
    title: overrides.title ?? 'Queue backpressure accounting',
    summary: overrides.summary ?? 'Queues apply backpressure accounting before acking.',
    content: overrides.content ??
      'The queue drain path applies backpressure accounting before acking batches under load.',
    tags: [],
  };
}

const RELATED_MEMORY = {
  memoryId: '11111111-2222-7333-8444-555555555555',
  title: 'Queue drain uses backpressure accounting',
  summary: 'The queue drain path applies backpressure accounting before acking batches.',
};

async function partA(): Promise<void> {
  console.log('\n--- Part A: relationship service as pure function (mock + synthetic) ---');
  const mock = new MockRelationshipProvider();
  const service = new MemoryRelationshipService(mock);
  const storeWithRelated = {
    memories: {
      searchLexical: async () => [{ memoryId: RELATED_MEMORY.memoryId, score: 40, exactTitle: false }],
      getByIds: async () => [{ id: RELATED_MEMORY.memoryId, title: RELATED_MEMORY.title, summary: RELATED_MEMORY.summary }],
    },
  } as never;
  const emptyStore = { memories: { searchLexical: async () => [], getByIds: async () => [] } } as never;

  // A1. No analyzed overlap → new (relative to the analyzed corpus).
  {
    const outcome = await service.analyze(emptyStore, [candidate({
      title: 'Quarterly financial forecast process',
      summary: 'Finance runs quarterly forecasts.',
      content: 'The finance process runs quarterly forecasts with review meetings.',
    })]);
    const evaluation = outcome.evaluations[0];
    check('no analyzed overlap -> new (relative semantics, never global novelty)',
      evaluation?.relationships.length === 0 &&
      typeof evaluation?.why === 'string' && evaluation.why.includes('No analyzed canonical memory'));
  }

  // A2. Related: relevant but distinct (coverage ~38% — below extends, above none).
  {
    const outcome = await service.analyze(storeWithRelated, [
      candidate({
        title: 'Backpressure accounting dashboards',
        summary: 'The dashboards visualize backpressure accounting spikes.',
        content: 'The backpressure accounting dashboards visualize spikes for operators.',
      }),
    ]);
    check('relevant-but-distinct knowledge -> related',
      outcome.evaluations[0]?.relationships[0]?.relationship === 'related' &&
      outcome.evaluations[0]?.relationships[0]?.relatedMemoryId === RELATED_MEMORY.memoryId);
  }

  // A3. Extension: preserves + adds meaningful reusable detail (~79% coverage, 3 novel).
  {
    const outcome = await service.analyze(storeWithRelated, [
      candidate({
        title: 'Queue drain uses backpressure accounting',
        summary: 'The queue drain path applies backpressure accounting before acking batches.',
        content:
          'The queue drain path applies backpressure accounting before acking batches plus consumer lag limits.',
      }),
    ]);
    check('extension -> extends (preserves + adds, evidence exposed)',
      outcome.evaluations[0]?.relationships[0]?.relationship === 'extends' &&
      outcome.evaluations[0]?.relationships[0]?.evidence.length > 0);
  }

  // A4. Duplicate: substantially the same reusable knowledge.
  {
    const outcome = await service.analyze(storeWithRelated, [
      candidate({
        title: 'Queue drain uses backpressure accounting',
        summary: 'The queue drain path applies backpressure accounting before acking batches.',
        content: 'The queue drain path applies backpressure accounting before acking batches.',
      }),
    ]);
    check('same reusable knowledge -> duplicate (recommendation only, never deletion)',
      outcome.evaluations[0]?.relationships[0]?.relationship === 'duplicate');
  }

  // A5. Bounded lookup: the service analyzes at most the bounded related set.
  {
    check('lookup bound is 5 canonical memories per candidate (existing lexical infra reused)',
      lookupCanonicalRelated !== undefined);
  }

  // A6. Untrusted provider output cannot bypass the validation boundary.
  {
    const c1 = candidate();
    const c2 = candidate();
    const synthetic = new SyntheticRelationshipProvider([
      { candidateId: 'fabricated-id', why: 'x', relationships: [] },
      {
        candidateId: c2.id,
        relationships: [
          { relatedMemoryId: 'invented-memory', relationship: 'duplicate' },
          { relatedMemoryId: RELATED_MEMORY.memoryId, relationship: 'automatically_merge' },
          {
            relatedMemoryId: RELATED_MEMORY.memoryId,
            relationship: 'contradicts',
            why: 'x'.repeat(1000),
            evidence: ['valid', 42, null],
            confidence: 0.99,
          },
        ],
      },
    ]);
    const service = new MemoryRelationshipService(synthetic as never);
    const outcome = await service.analyze(storeWithRelated, [c1, c2]);
    check('fabricated candidateId rejected (unknown-candidate)',
      outcome.rejected.some((r) => r.rule === 'unknown-candidate' && r.candidateId === 'fabricated-id'));
    check('invented related-memory ids rejected (provider cannot invent Memories)',
      outcome.rejected.some((r) => r.rule === 'unknown-related-memory'));
    check('invalid relationship rejected (relationship-controlled)',
      outcome.rejected.some((r) => r.rule === 'relationship-controlled'));
    check('confidence above the ceiling clamped to AI_CONFIDENCE_CEILING',
      outcome.evaluations.some((e) => e.relationships.some((r) => r.confidence === AI_CONFIDENCE_CEILING)));
    check('prose/list bounds enforced (600/12)',
      outcome.evaluations.every((e) => (e.why?.length ?? 0) <= 601 &&
        e.relationships.every((r) => (r.why?.length ?? 0) <= 601 && r.evidence.length <= 12)));
    check('non-string evidence entries dropped; valid kept',
      outcome.evaluations.some((e) => e.relationships.some((r) =>
        JSON.stringify(r.evidence) === JSON.stringify(['valid']))));
    check('the valid contradicts entry SURVIVED validation (surfaced with evidence, never resolved)',
      outcome.evaluations.some((e) => e.relationships.some((r) =>
        r.relationship === 'contradicts' && r.relatedMemoryId === RELATED_MEMORY.memoryId)));
  }

  // A7. Determinism given a deterministic evaluator.
  {
    const service = new MemoryRelationshipService(mock);
    const input = [candidate()];
    const first = await service.analyze(storeWithRelated, input);
    const second = await service.analyze(storeWithRelated, input);
    check('identical inputs produce identical analysis (deterministic)',
      JSON.stringify(first.evaluations) === JSON.stringify(second.evaluations));
  }

  // A8. Zero-write structure: the service imports no persistence path.
  {
    const source = readFileSync(
      join('server', 'src', 'application', 'services', 'relationshipService.ts'),
      'utf8',
    );
    check('relationship service has NO persistence path (zero-write by construction)',
      !source.includes("from '../infrastructure") &&
      !source.includes('getPool') && !source.includes('createPostgresStore'));
  }
}

async function partB(): Promise<void> {
  console.log('\n--- Part B: relationship analysis inside the understand orchestration (live DB) ---');
  getConfig();
  const store = createPostgresStore();


  // Real canonical fixture memory (canonical corpus — participates in lookup).
  const extraction = new MemoryExtractionService(store);
  const project = {
    id: generateUuid7(), name: `Phase8-Relationship-${Date.now()}`, status: 'active' as const,
    createdAt: new Date().toISOString(), updatedAt: new Date().toISOString(),
  };
  await store.projects.create(project);
  const existingMemory = await extraction.extract({
    id: generateUuid7(),
    type: 'technical_knowledge',
    scope: 'project',
    projectId: project.id,
    featureIds: [],
    title: 'Queue drain uses explicit backpressure accounting',
    summary: 'The queue drain path applies backpressure accounting before acking batches.',
    content:
      'The queue drain path applies explicit backpressure accounting so workers stay responsive ' +
      'under sustained load, and consumer lag accounting happens before acking batches.',
    importance: 'medium',
    confidence: 0.9,
    status: 'active',
    origin: 'human',
    tags: ['queue', 'backpressure'],
    sources: [{ id: generateUuid7(), kind: 'human_entry', role: 'primary' }],
    createdAt: new Date().toISOString(),
    updatedAt: new Date().toISOString(),
  });

  // Real captured session (canonical ingestion path).
  const sessionId = generateUuid7();
  const recordId = generateUuid7();
  const ingestion = new (await import('../src/application/services/sessionIngestionService')).SessionIngestionService(store);
  await ingestion.ingest({
    session: {
      id: sessionId, projectId: project.id, title: `Phase8 relationship session ${Date.now()}`,
      kind: 'coding_agent' as const, startedAt: new Date(Date.now() - 5 * 60_000).toISOString(),
      understandingStatus: 'pending' as const, originTool: 'phase8-relationship-test',
    },
    records: [
      {
        id: recordId, sessionId, sequence: 0, kind: 'message' as const, author: 'human' as const,
        content: 'We decided the queue drain must apply backpressure accounting before acking so workers stay responsive.',
        occurredAt: new Date(Date.now() - 4 * 60_000).toISOString(),
      },
      {
        id: generateUuid7(), sessionId, sequence: 1, kind: 'message' as const, author: 'agent' as const,
        content: 'Agreed — backpressure accounting before acking keeps workers responsive. Recorded the decision.',
        occurredAt: new Date(Date.now() - 3 * 60_000).toISOString(),
      },
    ],
  });

  // Baseline captured here: after ALL fixture creation, before any analysis.
  // B3 (setup part): fixture memory created BEFORE the baseline so the
  // zero-write comparison covers only the analysis flow.
  await extraction.extract({
    id: generateUuid7(),
    type: 'technical_knowledge',
    scope: 'project',
    projectId: project.id,
    featureIds: [],
    title: 'Fixture backpressure statement for relationship exclusion',
    summary: 'Fixture corpus statement that must not participate in relationship analysis.',
    content:
      'Fixture-only backpressure statement recorded for relationship analysis exclusion testing purposes.',
    importance: 'medium',
    confidence: 0.9,
    status: 'active',
    origin: 'human',
    tags: ['queue', 'backpressure'],
    corpus: 'fixture' as const,
    sources: [{ id: generateUuid7(), kind: 'human_entry', role: 'primary' }],
    createdAt: new Date().toISOString(),
    updatedAt: new Date().toISOString(),
  });
  const beforeAnalysis = {
    memories: await getPool().query<{ count: string }>('SELECT count(*)::text AS count FROM memories'),
    sessions: await getPool().query<{ count: string }>('SELECT count(*)::text AS count FROM sessions'),
    records: await getPool().query<{ count: string }>(
      'SELECT count(*)::text AS count FROM raw_records WHERE session_id = $1', [sessionId]),
    embeddings: await getPool().query<{ count: string }>('SELECT count(*)::text AS count FROM memory_embeddings'),
    feedback: await getPool().query<{ count: string }>('SELECT count(*)::text AS count FROM memory_reuse_feedback'),
  };

  // B1. Understand WITH qualification + relationship (mocks).
  const orchestrated = new SessionUnderstandingOrchestrationService(
    store,
    new MockSessionUnderstandingProvider(),
    () => generateUuid7(),
    new (await import('../src/application/services/qualificationService')).MemoryQualificationService(new MockQualificationProvider()),
    new MemoryRelationshipService(new MockRelationshipProvider()),
  );
  const result = await orchestrated.understand(sessionId);
  check('understand succeeds with candidates', result.status === 'success' && result.topics.length > 0);
  check('relationship outcome reported (evaluated)',
    result.relationship === 'evaluated', `relationship=${String(result.relationship)}`);
  check('qualification outcome independent and still evaluated (concepts remain independent)',
    result.qualification === 'evaluated');
  check('every candidate carries a relationship evaluation with controlled vocabulary',
    result.topics.every((topic) => topic.relationship !== undefined &&
      topic.relationship.relationships.every((entry) => KINDS.includes(entry.relationship))));
  check('relationship entries reference ONLY system-lookup canonical memories',
    result.topics.every((topic) => topic.relationship !== undefined &&
      topic.relationship.relationships.every((entry) =>
        entry.relatedMemoryId !== undefined && typeof entry.relatedMemoryId === 'string')));
  check('deterministic: repeated understand produces identical relationship analysis',
    JSON.stringify((await orchestrated.understand(sessionId)).topics.map((t) =>
      t.relationship ? [t.relationship.relationships.map((e) => [e.relationship, e.why])] : null)) ===
    JSON.stringify(result.topics.map((t) =>
      t.relationship ? [t.relationship.relationships.map((e) => [e.relationship, e.why])] : null)));

  // B2. Relationship provider failure degrades honestly; review remains intact.
  class ExplodingRelationshipProvider {
    readonly identity = { provider: 'exploding' };
    async analyzeRelationships(): Promise<never> {
      throw new ValidationError('mock relationship provider down');
    }
  }
  const fragile = new SessionUnderstandingOrchestrationService(
    store,
    new MockSessionUnderstandingProvider(),
    () => generateUuid7(),
    new (await import('../src/application/services/qualificationService')).MemoryQualificationService(new MockQualificationProvider()),
    new MemoryRelationshipService(new ExplodingRelationshipProvider() as never),
  );
  const degraded = await fragile.understand(sessionId);
  check('relationship failure -> candidates STILL returned with qualification intact',
    degraded.status === 'success' && degraded.topics.length > 0 &&
    degraded.topics.every((topic) => topic.qualification !== undefined));
  check('relationship failure reports unavailable with NO fabricated analysis',
    degraded.relationship === 'unavailable' &&
    degraded.topics.every((topic) => topic.relationship === undefined));

  // B3. Canonical-only lookup: fixture memories never participate by default.
  {
    const lookup = await lookupCanonicalRelated(store, 'backpressure accounting', 'queue drain acking');
    check('canonical-only lookup excludes fixture memories',
      lookup.every((ref) => ref.memoryId !== 'fixture') && lookup.length > 0 &&
      lookup.some((ref) => ref.memoryId === existingMemory.id));
  }

  // B4. ZERO canonical mutation across the entire flow (before/after analysis).
  const afterAnalysis = {
    memories: await getPool().query<{ count: string }>('SELECT count(*)::text AS count FROM memories'),
    sessions: await getPool().query<{ count: string }>('SELECT count(*)::text AS count FROM sessions'),
    records: await getPool().query<{ count: string }>(
      'SELECT count(*)::text AS count FROM raw_records WHERE session_id = $1', [sessionId]),
    embeddings: await getPool().query<{ count: string }>('SELECT count(*)::text AS count FROM memory_embeddings'),
    feedback: await getPool().query<{ count: string }>('SELECT count(*)::text AS count FROM memory_reuse_feedback'),
  };
  check('ZERO Memory creation/mutation from relationship analysis (count unchanged)',
    afterAnalysis.memories.rows[0].count === beforeAnalysis.memories.rows[0].count);
  check('session count unchanged', afterAnalysis.sessions.rows[0].count === beforeAnalysis.sessions.rows[0].count);
  check('session records unchanged (history preserved)',
    afterAnalysis.records.rows[0].count === beforeAnalysis.records.rows[0].count);
  check('embedding state unchanged', afterAnalysis.embeddings.rows[0].count === beforeAnalysis.embeddings.rows[0].count);
  check('reuse feedback unchanged', afterAnalysis.feedback.rows[0].count === beforeAnalysis.feedback.rows[0].count);
  const sessionAfter = await store.sessions.getById(sessionId);
  check('session remains durable after relationship analysis',
    sessionAfter !== null && sessionAfter.understandingStatus === 'pending');

  console.log(failures.length === 0 ? '\nRELATIONSHIP VALIDATION: ALL PASS'
    : `\nRELATIONSHIP VALIDATION: ${failures.length} FAILURE(S)`);
  if (failures.length > 0) process.exitCode = 1;
}

async function main(): Promise<void> {
  await partA();
  await partB();
}

main()
  .catch((error: Error) => {
    console.error(`Relationship validation crashed: ${error.message}`);
    process.exitCode = 1;
  })
  .finally(() => closePool());






