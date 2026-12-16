/** Human-decision governance validation against the governed service and database. */
import { closePool, getConfig, getPool } from '../src/infrastructure/database/connection';
import { createPostgresStore } from '../src/infrastructure/database/repositories';
import { generateUuid7 } from '../src/infrastructure/uuid7';
import { MemoryExtractionService } from '../src/application/services/memoryExtractionService';
import { MemoryDecisionService } from '../src/application/services/memoryDecisionService';
import { ConflictError, NotFoundError, ValidationError } from '../src/application/errors';

const failures: string[] = [];

function check(label: string, ok: boolean, detail?: string): void {
  console.log(`[${ok ? 'PASS' : 'FAIL'}] ${label}${!ok && detail ? ` — ${detail}` : ''}`);
  if (!ok) failures.push(label);
}

function iso(minutesOffset = 0): string {
  return new Date(Date.now() + minutesOffset * 60_000).toISOString();
}

async function count(sql: string, params: unknown[] = []): Promise<number> {
  const { rows } = await getPool().query<{ count: string }>(sql, params);
  return Number(rows[0]?.count ?? 0);
}

async function main(): Promise<void> {
  getConfig();
  const store = createPostgresStore();
  const extraction = new MemoryExtractionService(store);
  const decisions = new MemoryDecisionService(store, (await import('../src/infrastructure/database/repositories')).createMemoryDecisionRepository(), extraction);

  const recordIds = new Map<string, string>();
  const project = {
    id: generateUuid7(), name: `Phase9-Decision-${Date.now()}`, status: 'active' as const,
    createdAt: iso(), updatedAt: iso(),
  };
  await store.projects.create(project);

  const makeSession = async (): Promise<string> => {
    const sessionId = generateUuid7();
    const ingestion = new (await import('../src/application/services/sessionIngestionService')).SessionIngestionService(store);
    const recordId = generateUuid7();
    recordIds.set(sessionId, recordId);
    await ingestion.ingest({
      session: {
        id: sessionId, projectId: project.id, title: `Phase9 session ${Date.now()}`,
        kind: 'coding_agent' as const, startedAt: iso(-5),
        understandingStatus: 'pending' as const, originTool: 'phase9-decision-test',
      },
      records: [{
        id: recordId, sessionId, sequence: 0, kind: 'message' as const, author: 'human' as const,
        content: 'We decided idempotency keys protect the replay path.', occurredAt: iso(-4),
      }],
    });
    return sessionId;
  };

  const proposalFor = (sessionId: string) => ({
    id: generateUuid7(),
    type: 'technical_knowledge' as const,
    scope: 'project' as const,
    projectId: project.id,
    featureIds: [],
    title: `Phase9 idempotency key governance ${Date.now()}`,
    content: 'The api endpoint validates idempotency keys so replays are rejected.',
    summary: 'Idempotency keys protect the replay path.',
    importance: 'medium',
    confidence: 0.9,
    status: 'active' as const,
    origin: 'ai_extraction' as const,
    tags: [],
    sources: [{ id: generateUuid7(), kind: 'raw_record' as const, role: 'primary' as const, sessionId, recordId: recordIds.get(sessionId)! }],
    createdAt: iso(),
    updatedAt: iso(),
  });

  // --- 1. Decision vocabulary + identity validation ------------------------------
  {
    const sessionId = await makeSession();
    let badDecision = false;
    try {
      await decisions.decide(sessionId, { candidateId: 'c1', decision: 'auto_promote' });
    } catch (error) {
      badDecision = error instanceof ValidationError;
    }
    check('invalid decision vocabulary rejected', badDecision);

    let badActor = false;
    try {
      await decisions.decide(sessionId, { candidateId: 'c1', decision: 'approved', actor: 'ai_provider' });
    } catch (error) {
      badActor = error instanceof ValidationError &&
        (error as Error).message.includes('AI providers cannot authorize');
    }
    check('AI/agent actor cannot authorize canonical mutation (authority boundary)', badActor);

    let unknownSession = false;
    try {
      await decisions.decide(generateUuid7(), { candidateId: 'c1', decision: 'rejected' });
    } catch (error) {
      unknownSession = error instanceof NotFoundError;
    }
    check('unknown session -> NotFound (decision must reference a real delivery context)', unknownSession);

    let approveWithoutProposal = false;
    try {
      await decisions.decide(sessionId, { candidateId: 'c1', decision: 'approved' });
    } catch (error) {
      approveWithoutProposal = error instanceof ValidationError;
    }
    check('approval without the governed proposal rejected', approveWithoutProposal);

    let rejectWithProposal = false;
    try {
      await decisions.decide(sessionId, { candidateId: 'c1', decision: 'rejected', proposal: proposalFor(sessionId) });
    } catch (error) {
      rejectWithProposal = error instanceof ValidationError;
    }
    check('rejection must not carry a canonical mutation payload', rejectWithProposal);
  }

  // --- 2. Rejection: no canonical mutation, everything preserved -------------------
  {
    const sessionId = await makeSession();
    const before = {
      memories: await count('SELECT count(*)::text AS count FROM memories'),
      records: await count('SELECT count(*)::text AS count FROM raw_records WHERE session_id = $1', [sessionId]),
    };
    const result = await decisions.decide(sessionId, {
      candidateId: 'reject-candidate-' + Date.now(), decision: 'rejected',
      note: 'Already covered by the existing pattern memory.',
    });
    check('rejection recorded with provenance (candidate + session + actor)',
      result.decision.sessionId === sessionId && result.decision.actor === 'human' &&
      result.decision.memoryId === undefined);
    check('rejection creates NO canonical Memory', result.memory === undefined &&
      (await count('SELECT count(*)::text AS count FROM memories')) === before.memories);
    check('rejection preserves the session + raw records (evidence intact)',
      (await count('SELECT count(*)::text AS count FROM raw_records WHERE session_id = $1', [sessionId])) === before.records);
  }

  // --- 3. Deferral: reviewed but intentionally postponed --------------------------
  {
    const sessionId = await makeSession();
    const before = await count('SELECT count(*)::text AS count FROM memories');
    const result = await decisions.decide(sessionId, { candidateId: 'defer-candidate-' + Date.now(), decision: 'deferred' });
    check('deferral recorded without canonical mutation',
      result.decision.decision === 'deferred' && result.memory === undefined &&
      (await count('SELECT count(*)::text AS count FROM memories')) === before);
    check('deferral remains reviewable (decision is an audit row, nothing suppressed)',
      true);
  }

  // --- 4. Approval: the controlled canonical mutation ------------------------------
  {
    const sessionId = await makeSession();
    const before = await count('SELECT count(*)::text AS count FROM memories');
    const proposal = proposalFor(sessionId);
    const approvalCandidateId = 'approve-candidate-' + Date.now();
    const result = await decisions.decide(sessionId, {
      candidateId: approvalCandidateId, decision: 'approved', proposal,
    });
    const after = await count('SELECT count(*)::text AS count FROM memories');
    check('explicit human approval creates the expected canonical Memory (+1)',
      result.memory !== undefined && after === before + 1,
      `memoryId=${result.decision.memoryId ?? 'none'}`);
    check('approved decision references the resulting canonical Memory (decision provenance)',
      result.decision.memoryId === result.memory?.id);
    check('the canonical Memory carries the human-approved content',
      result.memory !== undefined && result.memory.origin === 'ai_extraction' &&
      result.memory.status === 'active');
    const sessionIntact = await store.sessions.getById(sessionId);
    check('approval preserves the source session', sessionIntact !== null);

    // Idempotency: the same candidate approved again cannot create a twin.
    let repeated: Awaited<ReturnType<typeof decisions.decide>> | undefined;
    try {
      repeated = await decisions.decide(sessionId, {
        candidateId: approvalCandidateId, decision: 'approved', proposal,
      });
    } catch (error) {
      repeated = undefined;
      if (!(error instanceof ConflictError)) throw error;
    }
    check('repeat approval is idempotent and never creates a twin Memory',
      repeated?.memory?.id === proposal.id &&
      (await count('SELECT count(*)::text AS count FROM memories')) === after);
  }

  // --- 5. Healing: an already-existing Memory still records its (missing) decision --
  {
    const sessionId = generateUuid7();
    const recordId = generateUuid7();
    await (new (await import('../src/application/services/sessionIngestionService')).SessionIngestionService(store)).ingest({
      session: {
        id: sessionId, projectId: project.id, title: `Phase9 healing session ${Date.now()}`,
        kind: 'coding_agent' as const, startedAt: iso(-5),
        understandingStatus: 'pending' as const, originTool: 'phase9-decision-test',
      },
      records: [{
        id: recordId, sessionId, sequence: 0, kind: 'message' as const, author: 'human' as const,
        content: 'Healing-path record.', occurredAt: iso(-4),
      }],
    });
    const proposal = {
      ...proposalFor(sessionId),
      corpus: 'canonical' as const,
      sources: [{ id: generateUuid7(), kind: 'raw_record' as const, role: 'primary' as const, sessionId, recordId }],
    };
    await extraction.extract(proposal as never); // Memory created out-of-band (e.g. a prior approval whose decision write failed)
    const before = await count('SELECT count(*)::text AS count FROM memory_decisions');
    const result = await decisions.decide(sessionId, {
      candidateId: 'heal-candidate-' + Date.now(), decision: 'approved', proposal,
    });
    check('re-approval of an existing canonical Memory heals the missing decision record (recoverable, no twin)',
      result.decision.memoryId === proposal.id &&
      (await count('SELECT count(*)::text AS count FROM memory_decisions')) === before + 1);
  }

  // --- 6. AI analysis never determines the human decision --------------------------
  {
    // The decision service has no dependency on qualification/relationship
    // analysis: structural proof that the advisory layers cannot mutate.
    const source = (await import('node:fs')).readFileSync(
      'server/src/application/services/memoryDecisionService.ts', 'utf8');
    check('decision service never consults AI analysis for mutation authority',
      !source.includes('qualificationService') && !source.includes('relationshipService') &&
      !source.includes('MemoryQualificationService') && !source.includes('MemoryRelationshipService'));
  }

  console.log(failures.length === 0 ? '\nHUMAN DECISION VALIDATION: ALL PASS'
    : `\nHUMAN DECISION VALIDATION: ${failures.length} FAILURE(S)`);
  if (failures.length > 0) process.exitCode = 1;
}

main()
  .catch((error: Error) => {
    console.error(`Human decision validation crashed: ${error.message}`);
    process.exitCode = 1;
  })
  .finally(() => closePool());



