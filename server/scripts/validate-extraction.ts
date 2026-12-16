/** End-to-end extraction validation with a fake provider and PostgreSQL. */
import {
  AI_CONFIDENCE_CEILING,
  type Memory,
  type Project,
  type RawRecord,
  type Session,
} from '../../src/domain';
import { closePool, getPool } from '../src/infrastructure/database/connection';
import { createPostgresStore } from '../src/infrastructure/database/repositories';
import { generateUuid7 } from '../src/infrastructure/uuid7';
import { ConflictError, LLMProviderError, NotFoundError, ValidationError } from '../src/application/errors';
import type {
  ExtractionRequestContext,
  ExtractionResult,
  LLMExtractionPort,
} from '../src/application/ports';
import { AiExtractionService, EXTRACTION_INSTRUCTION_VERSION } from '../src/application/services/aiExtractionService';
import { MemoryExtractionService } from '../src/application/services/memoryExtractionService';

const failures: string[] = [];

function check(label: string, ok: boolean, detail?: string): void {
  console.log(`[${ok ? 'PASS' : 'FAIL'}] ${label}${!ok && detail ? ` — ${detail}` : ''}`);
  if (!ok) failures.push(label);
}

async function expectError<E extends Error>(label: string, errorType: new (...args: never[]) => E, attempt: () => Promise<unknown>): Promise<void> {
  try {
    await attempt();
    check(label, false, 'unexpectedly succeeded');
  } catch (error) {
    check(label, error instanceof errorType, `got ${(error as Error).constructor.name}`);
  }
}

function iso(offsetMinutes = 0): string {
  return new Date(Date.now() + offsetMinutes * 60_000).toISOString();
}

/** FAKE provider defined entirely in this test file — no real provider import. */
class FakeLLMExtractionPort implements LLMExtractionPort {
  public lastRequest?: ExtractionRequestContext;
  constructor(private respond: (ctx: ExtractionRequestContext) => Promise<ExtractionResult>) {}
  async extractMemories(ctx: ExtractionRequestContext): Promise<ExtractionResult> {
    this.lastRequest = ctx;
    return this.respond(ctx);
  }
}

async function durableMemoryCount(): Promise<number> {
  const { rows } = await getPool().query<{ count: string }>('SELECT count(*)::text AS count FROM memories');
  return Number(rows[0].count);
}

async function main(): Promise<void> {
  const store = createPostgresStore();
  const approvalService = new MemoryExtractionService(store);

  // --- Fixture: project + understood session with three records -------------
  const project: Project = {
    id: generateUuid7(), name: `Phase5-${Date.now()}`, status: 'active',
    createdAt: iso(), updatedAt: iso(),
  };
  await store.projects.create(project);

  const session: Session = {
    id: generateUuid7(), projectId: project.id, title: 'Vector search latency',
    kind: 'coding_agent', startedAt: iso(-20), endedAt: iso(),
    understandingStatus: 'pending', originTool: 'phase5-test',
  };
  await store.sessions.create(session);
  const records: RawRecord[] = [
    { id: generateUuid7(), sessionId: session.id, sequence: 0, kind: 'message', author: 'human',
      content: 'Hybrid search takes 900ms per query on the large corpus.', occurredAt: iso(-10) },
    { id: generateUuid7(), sessionId: session.id, sequence: 1, kind: 'message', author: 'agent',
      content: 'We should pre-filter by normalized tag before reranking to cut latency.', occurredAt: iso(-8) },
    { id: generateUuid7(), sessionId: session.id, sequence: 2, kind: 'tool_output', author: 'tool',
      content: 'benchmark: prefilter cuts p95 to 210ms', occurredAt: iso(-6) },
  ];
  await store.rawRecords.createMany(records);

  let memoryCountBefore = await durableMemoryCount();

  // --- 1. Understanding-state gate -------------------------------------------
  const pendingSessionId = session.id;
  const makeService = (port: LLMExtractionPort) =>
    new AiExtractionService(store, port, () => generateUuid7());
  await expectError('REJECT extraction of pending session', ConflictError, () =>
    makeService(new FakeLLMExtractionPort(async () => ({ proposals: [], meta: {} as never })))
      .extractFromSession(pendingSessionId));

  await store.sessions.setUnderstandingStatus(session.id, 'understood', 'Agreed on tag pre-filtering.');

  // --- 2. Valid extraction: candidates returned, ZERO durable writes ----------
  const fake: FakeLLMExtractionPort = new FakeLLMExtractionPort(async (ctx) => ({
    proposals: [
      {
        type: 'decision',
        title: 'Pre-filter retrieval by normalized tag before reranking',
        content: 'Tag pre-filtering reduces the reranking candidate set and cut p95 latency from 900ms to 210ms.',
        summary: 'Pre-filter before rerank for latency.',
        importance: 'high',
        confidence: 0.99, // above ceiling -> must be clamped
        tags: ['RETRIEVAL ', 'retrieval'],
        sourceRecordIds: [records[1].id, records[2].id],
      },
      {
        type: 'problem',
        title: 'Slow hybrid search on large corpora',
        content: 'Queries take ~900ms without pre-filtering.',
        summary: 'Latency problem on large corpus.',
        importance: 'high',
        confidence: 0.9,
        sourceRecordIds: [records[0].id],
      },
    ],
    meta: {
      provider: 'fake', model: 'fake-1', promptVersion: ctx.instructionVersion, durationMs: 3,
    },
  }));
  const service = makeService(fake);

  const outcome = await service.extractFromSession(session.id);
  check('extraction returns two valid candidates',
    outcome.candidates.length === 2 && outcome.candidates.every((c) => c.status === 'valid'));
  check('zero durable writes during extraction',
    (await durableMemoryCount()) === memoryCountBefore);
  check('provider context received full evidence + instruction version',
    fake.lastRequest?.instructionVersion === EXTRACTION_INSTRUCTION_VERSION &&
    fake.lastRequest?.records.length === 3);
  const decisionCandidate = outcome.candidates[0];
  check('AI confidence clamped to ceiling',
    decisionCandidate.proposal!.confidence === AI_CONFIDENCE_CEILING);
  check('AI candidate carries ai_extraction origin + active status',
    decisionCandidate.proposal!.origin === 'ai_extraction' && decisionCandidate.proposal!.status === 'active');
  check('scope/project derived from session, not model',
    decisionCandidate.proposal!.projectId === project.id &&
    decisionCandidate.proposal!.scope === 'project');
  check('tags normalized and deduplicated',
    JSON.stringify(decisionCandidate.proposal!.tags) === JSON.stringify(['retrieval']));
  check('provenance wired to real records with generated source ids',
    decisionCandidate.proposal!.sources.every(
      (s) => s.sessionId === session.id && ['raw_record'].includes(s.kind) && s.role === 'primary'));

  // --- 3. Schema-stage rejection ------------------------------------------------
  const malformedOutcome = await makeService(new FakeLLMExtractionPort(async () => ({
    proposals: [
      { type: 'conversation', title: '', content: '', summary: '', confidence: 'high' },   // unknown type etc.
      { type: 'decision', title: 'ok', content: 'c', summary: 's', confidence: 0.5, sourceRecordIds: [] }, // empty provenance
      'not even an object' as unknown as Record<string, unknown>, // defensive: schema stage must still reject
    ],
    meta: { provider: 'fake', model: 'fake-1', promptVersion: EXTRACTION_INSTRUCTION_VERSION, durationMs: 1 },
  }))).extractFromSession(session.id);
  check('malformed payloads rejected at schema stage',
    malformedOutcome.candidates.every((c) => c.status === 'rejected' && c.rejections[0].stage === 'schema'));
  check('schema rejection still performs zero writes',
    (await durableMemoryCount()) === memoryCountBefore);

  // --- 4. Provenance-stage rejection (hallucinated / foreign / malformed ids) ----
  const hallucinated = await makeService(new FakeLLMExtractionPort(async () => ({
    proposals: [
      { type: 'lesson', title: 't', content: 'c', summary: 's', confidence: 0.5,
        sourceRecordIds: [generateUuid7()] },                                        // unknown id
      { type: 'lesson', title: 't', content: 'c', summary: 's', confidence: 0.5,
        sourceRecordIds: ['not-a-uuid'] },                                            // malformed id
    ],
    meta: { provider: 'fake', model: 'fake-1', promptVersion: EXTRACTION_INSTRUCTION_VERSION, durationMs: 1 },
  }))).extractFromSession(session.id);
  check('hallucinated provenance rejected at provenance stage',
    hallucinated.candidates[0].status === 'rejected' &&
      hallucinated.candidates[0].rejections.some((r) => r.rule === 'hallucinated-evidence'));
  check('malformed identifier rejected at provenance stage',
    hallucinated.candidates[1].rejections.some((r) => r.rule === 'malformed-identifier'));

  // --- 5. Provider failure -> zero writes ------------------------------------------
  await expectError('provider unavailable surfaces as LLMProviderError', LLMProviderError, () =>
    makeService(new FakeLLMExtractionPort(async () => {
      throw new LLMProviderError('unavailable', 'boom');
    })).extractFromSession(session.id));
  await expectError('provider timeout surfaces as LLMProviderError', LLMProviderError, () =>
    makeService(new FakeLLMExtractionPort(async () => {
      throw new LLMProviderError('timeout', 'slow');
    })).extractFromSession(session.id));
  check('provider failure performed zero writes', (await durableMemoryCount()) === memoryCountBefore);

  // --- 6. Empty extraction is a success with zero candidates ------------------------
  const emptyOutcome = await makeService(new FakeLLMExtractionPort(async () => ({
    proposals: [],
    meta: { provider: 'fake', model: 'fake-1', promptVersion: EXTRACTION_INSTRUCTION_VERSION, durationMs: 1 },
  }))).extractFromSession(session.id);
  check('empty extraction returns zero candidates', emptyOutcome.candidates.length === 0);

  // --- 7. Re-extraction allowed under documented policy ------------------------------
  const again = await service.extractFromSession(session.id);
  check('idempotency policy: re-extraction allowed while human-gated', again.candidates.length === 2);

  // --- 8. Unknown session ------------------------------------------------------------
  await expectError('unknown session -> 404-class NotFoundError', NotFoundError, () =>
    service.extractFromSession(generateUuid7()));
  await expectError('malformed session id -> ValidationError', ValidationError, () =>
    service.extractFromSession('not-a-uuid'));

  // --- 9. Approval through the EXISTING path persists with ai_extraction ---------------
  const proposal = decisionCandidate.proposal as Memory;
  await approvalService.extract(proposal); // same gate POST /api/memories uses
  const stored = await store.memories.getById(proposal.id);
  check('approved candidate persisted via existing flow with origin=ai_extraction',
    stored?.origin === 'ai_extraction' && stored?.type === 'decision');
  check('approval added exactly one durable memory',
    (await durableMemoryCount()) === memoryCountBefore + 1);

  // Duplicate id must be rejected by existing duplicate protection.
  await expectError('duplicate candidate id rejected by existing path', ValidationError, () =>
    approvalService.extract(proposal));

  console.log(failures.length === 0 ? '\nEXTRACTION VALIDATION: ALL PASS'
    : `\nEXTRACTION VALIDATION: ${failures.length} FAILURE(S)`);
  if (failures.length > 0) process.exitCode = 1;
}

main()
  .catch((error: Error) => {
    console.error(error.message);
    process.exitCode = 1;
  })
  .finally(() => closePool());
