/** Qualification validation covering the pure service and database orchestration. */
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { closePool, getConfig, getPool } from '../src/infrastructure/database/connection';
import { createPostgresStore } from '../src/infrastructure/database/repositories';
import { generateUuid7 } from '../src/infrastructure/uuid7';
import { MockSessionUnderstandingProvider } from '../src/infrastructure/llm/mockSessionUnderstandingProvider';
import { MockQualificationProvider } from '../src/infrastructure/llm/mockQualificationProvider';
import { AI_CONFIDENCE_CEILING } from '../../src/domain';
import type {
  QualificationProposal,
} from '../src/application/ports';
import {
  MemoryQualificationService,
} from '../src/application/services/qualificationService';
import { SessionUnderstandingOrchestrationService } from '../src/application/services/sessionUnderstandingOrchestrationService';
import { MemoryExtractionService } from '../src/application/services/memoryExtractionService';
import { ValidationError } from '../src/application/errors';

const failures: string[] = [];

function check(label: string, ok: boolean, detail?: string): void {
  console.log(`[${ok ? 'PASS' : 'FAIL'}] ${label}${!ok && detail ? ` — ${detail}` : ''}`);
  if (!ok) failures.push(label);
}

const DECISIONS = ['new_memory_candidate', 'not_memory_worthy', 'possible_existing_knowledge'] as const;

/** Scripted UNTRUSTED provider for validation-boundary tests. */
class SyntheticQualificationProvider {
  readonly identity = { provider: 'synthetic-test-double' };
  constructor(private readonly proposals: QualificationProposal[]) {}
  async qualifyCandidates(
    _candidates: unknown[],
    options: { promptVersion: string },
  ) {
    return {
      proposals: this.proposals,
      meta: { provider: this.identity.provider, promptVersion: options.promptVersion, durationMs: 1 },
    };
  }
}

// ---------------------------------------------------------------------------
// Part A: qualification service as a pure function
// ---------------------------------------------------------------------------

function candidate(overrides: Partial<{
  id: string; title: string; summary: string; content: string;
}> = {}): { id: string; title: string; summary: string; content: string; tags: string[] } {
  return {
    id: overrides.id ?? generateUuid7(),
    title: overrides.title ?? 'Queue backpressure design',
    summary: overrides.summary ?? 'Queues apply backpressure when full.',
    content: overrides.content ??
      'The queue drain path applies backpressure so workers stay responsive under sustained load.',
    tags: [],
  };
}

async function partA(): Promise<void> {
  console.log('\n--- Part A: qualification service as pure function (mock + synthetic) ---');
  const mock = new MockQualificationProvider();
  const service = new MemoryQualificationService(mock);
  const emptyStore = { memories: { searchLexical: async () => [], getByIds: async () => [] } } as never;

  // A1. Memory-worthy: reusable architectural knowledge.
  {
    const outcome = await service.qualify(emptyStore, [
      candidate({
        title: 'PostgreSQL is the authoritative durable source of truth',
        summary: 'Embeddings are derived retrieval artifacts beside the canonical store.',
        content:
          'PostgreSQL remains the authoritative durable source of truth for canonical Memory; ' +
          'embeddings are provider-scoped derived retrieval mechanisms and never a source of truth.',
      }),
    ]);
    const evaluation = outcome.evaluations[0];
    check('architectural knowledge qualifies as new_memory_candidate',
      evaluation?.decision === 'new_memory_candidate', `decision=${evaluation?.decision}`);
    check('qualification explains the recommendation (why evidence)',
      typeof evaluation?.why === 'string' && evaluation.why.length > 0);
    check('no related memories lookup hits -> stays eligible as a new candidate',
      evaluation?.relatedMemoryIds.length === 0);
  }

  // A2. Trivial activity is not memory-worthy.
  {
    const outcome = await service.qualify(emptyStore, [
      candidate({ title: 'Ran the test suite', summary: 'Tests ran successfully.', content: 'Ran the test.' }),
    ]);
    check('trivial activity qualifies as not_memory_worthy',
      outcome.evaluations[0]?.decision === 'not_memory_worthy');
  }

  // A3. Session-specific detail is not memory-worthy.
  {
    const outcome = await service.qualify(emptyStore, [
      candidate({ title: 'Line 214 change', summary: 'Adjusted one line.', content: 'Changed line 214 for the task.' }),
    ]);
    check('session-specific detail qualifies as not_memory_worthy',
      outcome.evaluations[0]?.decision === 'not_memory_worthy');
  }

  // A4. Business rule knowledge is memory-worthy.
  {
    const outcome = await service.qualify(emptyStore, [
      candidate({
        title: 'Assessment import requires authoritative position resolution',
        summary: 'Import must resolve Position Code against the Positions API before enrichment.',
        content:
          'The assessment import validator resolves Position Code against the authoritative Positions API ' +
          'before using LMS records for enrichment, so imported positions never contradict the API catalog.',
      }),
    ]);
    check('business/implementation rule qualifies as new_memory_candidate',
      outcome.evaluations[0]?.decision === 'new_memory_candidate');
  }

  // A5. Resembling existing knowledge is a preliminary signal, NEVER a duplicate verdict.
  {
    const relatedStore = {
      memories: {
        searchLexical: async () => [{ memoryId: 'existing-1', score: 40, exactTitle: false }],
        getByIds: async () => [{
          id: 'existing-1', title: 'Kontext relay drops messages under load',
          summary: 'Kontext relay drops messages under sustained load spikes.',
        }],
      },
    } as never;
    const outcome = await service.qualify(relatedStore, [
      candidate({
        title: 'Kontext relay drops messages',
        summary: 'Kontext relay drops messages under load.',
        content: 'Relay drops messages under load.',
      }),
    ]);
    const evaluation = outcome.evaluations[0];
    check('candidate resembling existing knowledge -> possible_existing_knowledge (preliminary signal only)',
      evaluation?.decision === 'possible_existing_knowledge' &&
      evaluation.relatedMemoryIds.includes('existing-1'));
    check('the recommendation explicitly defers the relationship to the human',
      typeof evaluation?.why === 'string' && evaluation.why.includes('HUMAN review'));
  }

  // A6. Extension: meaningfully new content beyond similar knowledge stays a new candidate.
  {
    const store = {
      memories: {
        searchLexical: async () => [{ memoryId: 'existing-1', score: 40, exactTitle: true }],
        getByIds: async () => [{
          id: 'existing-1', title: 'Kontext relay drops messages under load',
          summary: 'Kontext relay drops messages under sustained load spikes.',
        }],
      },
    } as never;
    const outcome = await service.qualify(store, [
      candidate({
        title: 'Kontext relay drops messages under sustained load spikes',
        summary: 'Kontext relay drops messages under sustained load spikes.',
        content:
          'Kontext relay drops messages under sustained load spikes plus consumer lag accounting.',
      }),
    ]);
    check('extension of similar knowledge remains a new_memory_candidate (never discarded for similarity)',
      outcome.evaluations[0]?.decision === 'new_memory_candidate' &&
      outcome.evaluations[0]?.why?.includes('Extends') === true);
  }

  // A7. Untrusted provider output cannot bypass the validation boundary.
  {
    const c1 = candidate();
    const c2 = candidate();
    const c3 = candidate();
    const c4 = candidate();
    const synthetic = new SyntheticQualificationProvider([
      { candidateId: 'fabricated-id', decision: 'new_memory_candidate' },
      { candidateId: c2.id, decision: 'automatically_promote' },
      {
        candidateId: c3.id,
        decision: 'new_memory_candidate',
        why: 'x'.repeat(1000),
        reusableKnowledge: Array.from({ length: 20 }, (_, i) => `term${i}`),
        confidence: 0.99,
      },
      {
        candidateId: c4.id,
        decision: 'not_memory_worthy',
        evidence: ['valid', 42, null],
      },
    ]);
    const service = new MemoryQualificationService(synthetic as never);
    const outcome = await service.qualify(emptyStore, [c1, c2, c3, c4]);

    check('fabricated candidateId rejected (unknown-candidate), never attached',
      outcome.rejected.some((r) => r.rule === 'unknown-candidate' &&
        !outcome.evaluations.some((e) => e.candidateId === 'fabricated-id')));
    check('unknown decision rejected (decision-controlled), never guessed',
      outcome.rejected.some((r) => r.rule === 'decision-controlled'));
    check('confidence above the ceiling clamped to AI_CONFIDENCE_CEILING',
      outcome.evaluations.some((e) => e.confidence === AI_CONFIDENCE_CEILING));
    check('prose and list bounds enforced (600/12)',
      outcome.evaluations.every((e) => (e.why?.length ?? 0) <= 601 && e.reusableKnowledge.length <= 12));
    check('non-string evidence entries dropped; valid kept',
      outcome.evaluations.some((e) => JSON.stringify(e.evidence) === JSON.stringify(['valid'])));
  }

  // A8. Determinism given a deterministic evaluator.
  {
    const service = new MemoryQualificationService(mock);
    const store = emptyStore;
    const input = [candidate()];
    const first = await service.qualify(store, input);
    const second = await service.qualify(store, input);
    check('identical inputs produce identical qualification (deterministic)',
      JSON.stringify(first.evaluations) === JSON.stringify(second.evaluations));
  }

  // A9. Zero-write structure: the service imports no persistence path.
  {
    const source = readFileSync(
      join('server', 'src', 'application', 'services', 'qualificationService.ts'),
      'utf8',
    );
    check('qualification service has NO persistence path (zero-write by construction)',
      !source.includes("from '../infrastructure") &&
      !source.includes('getPool') && !source.includes('createPostgresStore'));
  }
}

// ---------------------------------------------------------------------------
// Part B: orchestration integration over the live database
// ---------------------------------------------------------------------------

async function partB(): Promise<void> {
  console.log('\n--- Part B: qualification inside the understand orchestration (live DB) ---');
  getConfig();
  const store = createPostgresStore();

  // Real canonical fixture: a project memory whose vocabulary the candidate
  // resembles (for the existing-knowledge lookup path).
  const extraction = new MemoryExtractionService(store);
  const project = {
    id: generateUuid7(), name: `Gap5-Qualification-${Date.now()}`, status: 'active' as const,
    createdAt: new Date().toISOString(), updatedAt: new Date().toISOString(),
  };
  await store.projects.create(project);
  await extraction.extract({
    id: generateUuid7(),
    type: 'technical_knowledge',
    scope: 'project',
    projectId: project.id,
    featureIds: [],
    title: 'Queue drain uses explicit backpressure accounting',
    summary: 'The queue drain path applies backpressure accounting before acking batches.',
    content:
      'The queue drain path applies explicit backpressure accounting so workers stay responsive ' +
      'under sustained load, and consumers lag accounting happens before acking batches.',
    importance: 'medium',
    confidence: 0.9,
    status: 'active',
    origin: 'human',
    tags: ['queue', 'backpressure'],
    corpus: 'fixture',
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
      id: sessionId,
      projectId: project.id,
      title: `Gap5 qualification session ${Date.now()}`,
      kind: 'coding_agent' as const,
      startedAt: new Date(Date.now() - 5 * 60_000).toISOString(),
      understandingStatus: 'pending' as const,
      originTool: 'gap5-qualification-test',
    },
    records: [
      {
        id: recordId, sessionId, sequence: 0, kind: 'message' as const, author: 'human' as const,
        content: 'We decided the queue drain must apply backpressure accounting before acking so workers stay responsive.',
        occurredAt: new Date(Date.now() - 4 * 60_000).toISOString(),
      },
      {
        id: generateUuid7(), sessionId, sequence: 1, kind: 'message' as const, author: 'agent' as const,
        content: 'Agreed — backpressure accounting before acking keeps workers responsive under sustained load. Recorded the decision.',
        occurredAt: new Date(Date.now() - 3 * 60_000).toISOString(),
      },
    ],
  });

  const beforeMemories = await getPool().query<{ count: string }>('SELECT count(*)::text AS count FROM memories');
  const beforeRecords = await getPool().query<{ count: string }>(
    'SELECT count(*)::text AS count FROM raw_records WHERE session_id = $1', [sessionId]);

  // B1. Understand WITH qualification (mocks): candidates carry recommendations.
  const orchestrated = new SessionUnderstandingOrchestrationService(
    store,
    new MockSessionUnderstandingProvider(),
    () => generateUuid7(),
    new MemoryQualificationService(new MockQualificationProvider()),
  );
  const result = await orchestrated.understand(sessionId);
  check('understand succeeds with candidates', result.status === 'success' && result.topics.length > 0);
  check('qualification outcome reported (evaluated)',
    result.qualification === 'evaluated', `qualification=${String(result.qualification)}`);
  check('every candidate carries a controlled qualification decision',
    result.topics.every((topic) => topic.qualification !== undefined &&
      DECISIONS.includes(topic.qualification.decision)));
  check('qualification includes system-derived existing-knowledge context (lookup ran)',
    result.topics.every((topic) => topic.qualification !== undefined &&
      Array.isArray(topic.qualification.relatedMemoryIds)));
  check('repeated understand with the mock evaluator produces identical recommendations (deterministic)',
    JSON.stringify((await orchestrated.understand(sessionId)).topics.map((t) =>
      t.qualification ? [t.qualification.decision, t.qualification.why] : null)) ===
    JSON.stringify(result.topics.map((t) =>
      t.qualification ? [t.qualification.decision, t.qualification.why] : null)));

  // B2. Qualification failure degrades honestly; topics + review remain intact.
  class ExplodingQualificationProvider {
    readonly identity = { provider: 'exploding' };
    async qualifyCandidates(): Promise<never> {
      throw new ValidationError('mock qualification provider down');
    }
  }
  const fragile = new SessionUnderstandingOrchestrationService(
    store,
    new MockSessionUnderstandingProvider(),
    () => generateUuid7(),
    new MemoryQualificationService(new ExplodingQualificationProvider() as never),
  );
  const degraded = await fragile.understand(sessionId);
  check('qualification failure -> topics STILL returned (human review intact)',
    degraded.status === 'success' && degraded.topics.length > 0);
  check('qualification failure reports unavailable with NO fabricated decisions',
    degraded.qualification === 'unavailable' &&
    degraded.topics.every((topic) => topic.qualification === undefined));

  // B3. Empty session: the qualification provider is never consulted.
  {
    const emptySessionId = generateUuid7();
    await ingestion.ingest({
      session: {
        id: emptySessionId, projectId: project.id, title: `Gap5 empty ${Date.now()}`,
        kind: 'chat' as const, startedAt: new Date().toISOString(),
        understandingStatus: 'pending' as const, originTool: 'gap5-qualification-test',
      },
      records: [{
        id: generateUuid7(), sessionId: emptySessionId, sequence: 0,
        kind: 'work_event' as const, author: 'system' as const,
        content: 'server restarted', occurredAt: new Date().toISOString(),
      }],
    });
    const empty = await orchestrated.understand(emptySessionId);
    check('no semantic records -> empty outcome, qualification skipped (provider never consulted)',
      empty.status === 'empty' && empty.qualification === 'skipped');
  }

  // B4. ZERO canonical mutation + session preservation.
  const afterMemories = await getPool().query<{ count: string }>('SELECT count(*)::text AS count FROM memories');
  const afterRecords = await getPool().query<{ count: string }>(
    'SELECT count(*)::text AS count FROM raw_records WHERE session_id = $1', [sessionId]);
  check('qualification performs ZERO Memory creation (corpus count unchanged)',
    beforeMemories.rows[0].count === afterMemories.rows[0].count);
  check('not_memory_worthy verdicts NEVER delete or modify the source session (records intact)',
    beforeRecords.rows[0].count === afterRecords.rows[0].count);
  const sessionAfter = await store.sessions.getById(sessionId);
  check('session remains durable after qualification (history preserved)',
    sessionAfter !== null && sessionAfter.understandingStatus === 'pending');

  console.log(failures.length === 0 ? '\nQUALIFICATION VALIDATION: ALL PASS'
    : `\nQUALIFICATION VALIDATION: ${failures.length} FAILURE(S)`);
  if (failures.length > 0) process.exitCode = 1;
}

async function main(): Promise<void> {
  await partA();
  await partB();
}

main()
  .catch((error: Error) => {
    console.error(`Qualification validation crashed: ${error.message}`);
    process.exitCode = 1;
  })
  .finally(() => closePool());



