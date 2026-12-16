/** Application-service integration validation against PostgreSQL. */
import {
  MemoryTransitionError,
  type Feature,
  type Memory,
  type Project,
  type RawRecord,
  type Session,
} from '../../src/domain';
import { closePool } from '../src/infrastructure/database/connection';
import { createPostgresStore } from '../src/infrastructure/database/repositories';
import { generateUuid7 } from '../src/infrastructure/uuid7';
import {
  ConflictError,
  DomainValidationError,
  NotFoundError,
  ValidationError,
} from '../src/application/errors';
import { LifecycleService } from '../src/application/services/lifecycleService';
import { MemoryExtractionService } from '../src/application/services/memoryExtractionService';
import { MemoryQueryService } from '../src/application/services/memoryQueryService';
import { SessionIngestionService } from '../src/application/services/sessionIngestionService';

const failures: string[] = [];

function check(label: string, ok: boolean, detail?: string): void {
  console.log(`[${ok ? 'PASS' : 'FAIL'}] ${label}${!ok && detail ? ` — ${detail}` : ''}`);
  if (!ok) failures.push(label);
}

async function expectError<E extends Error>(
  label: string,
  errorType: new (...args: never[]) => E,
  attempt: () => Promise<unknown>,
): Promise<void> {
  try {
    await attempt();
    check(label, false, 'unexpectedly succeeded');
  } catch (error) {
    check(label, error instanceof errorType, `got ${(error as Error).constructor.name}: ${(error as Error).message}`);
  }
}

function iso(minutesOffset = 0): string {
  return new Date(Date.now() + minutesOffset * 60_000).toISOString();
}

async function main(): Promise<void> {
  const store = createPostgresStore();
  const ingestion = new SessionIngestionService(store);
  const extraction = new MemoryExtractionService(store);
  const lifecycle = new LifecycleService(store);
  const queries = new MemoryQueryService(store);

  // --- Fixture ---------------------------------------------------------------
  const project: Project = {
    id: generateUuid7(), name: `Phase4-Project-${Date.now()}`, status: 'active',
    createdAt: iso(), updatedAt: iso(),
  };
  await store.projects.create(project);
  const feature: Feature = {
    id: generateUuid7(), projectId: project.id, name: 'Permissions', status: 'active',
  };
  await store.features.create(feature);

  const session: Session = {
    id: generateUuid7(), projectId: project.id, title: 'Phase 4 ingestion run',
    kind: 'coding_agent', startedAt: iso(-30), endedAt: iso(),
    understandingStatus: 'pending', originTool: 'phase4-test',
  };

  let seq = 0;
  const record = (content: string, kind: RawRecord['kind'] = 'message', author: RawRecord['author'] = 'human'): RawRecord => ({
    id: generateUuid7(), sessionId: session.id, sequence: seq++, kind, author, content, occurredAt: iso(),
  });

  // --- 1. Controlled ingestion -------------------------------------------------
  const records = [
    record('The export dialog freezes on large files.'),
    record('Likely synchronous PNG encoding on the main thread.', 'message', 'agent'),
    record('profiler: encodePng 4.2s blocking', 'tool_output', 'tool'),
  ];
  const ingested = await ingestion.ingest({ session, records });
  check('ingestion persists session and ordered records',
    ingested.records.length === 3 &&
      (await store.rawRecords.listBySession(session.id)).map((r) => r.sequence).join(',') === '0,1,2');

  const foreignSessionId = generateUuid7();
  const mismatchedRecords = records.map((r) => ({ ...r }));
  await expectError('REJECT record citing a different session', DomainValidationError, () =>
    ingestion.ingest({
      session,
      records: [{ ...mismatchedRecords[0], sessionId: foreignSessionId }],
    }));

  const badSession: Session = { ...session, id: generateUuid7(), endedAt: iso(-60) };
  await expectError('REJECT session ending before it starts', DomainValidationError, () =>
    ingestion.ingest({ session: badSession, records: [] }));

  const unordered = [record('c'), record('a')];
  unordered[1].sequence = 0;
  const unorderedSession: Session = { ...session, id: generateUuid7() };
  for (const r of unordered) r.sessionId = unorderedSession.id;
  await expectError('REJECT non-increasing record order', DomainValidationError, () =>
    ingestion.ingest({ session: unorderedSession, records: unordered }));

  const duplicateSession: Session = { ...session };
  await expectError('REJECT duplicate session id', ConflictError, () =>
    ingestion.ingest({ session: duplicateSession, records: [] }));

  await expectError('REJECT ingestion citing unknown project', ValidationError, () =>
    ingestion.ingest({
      session: { ...session, id: generateUuid7(), projectId: generateUuid7() },
      records: [],
    }));

  // --- 2. Understanding pipeline ------------------------------------------------
  await expectError('REJECT failed understanding without summary', ValidationError, () =>
    ingestion.recordUnderstanding(session.id, 'failed'));

  const understood = await ingestion.recordUnderstanding(session.id, 'understood',
    'Diagnosed main-thread PNG encoding; decided to move encoding off-thread.');
  check('understanding advances to terminal state', understood.understandingStatus === 'understood');
  await expectError('REJECT re-understanding a terminal session', ConflictError, () =>
    ingestion.recordUnderstanding(session.id, 'understood'));

  // --- 3. Extraction approval -----------------------------------------------------
  const memoryOf = (over: Partial<Memory>): Memory => ({
    id: generateUuid7(),
    type: 'decision',
    scope: 'project',
    projectId: project.id,
    featureIds: [feature.id],
    title: 'Move PNG encoding off the main thread',
    content: 'Encoding runs in a worker; the UI thread only posts image buffers.',
    summary: 'Off-thread PNG encoding decision.',
    importance: 'high',
    confidence: 0.95,
    status: 'active',
    origin: 'human',
    tags: ['PERFORMANCE ', 'performance'],
    sources: [{
      id: generateUuid7(), kind: 'raw_record', role: 'primary',
      sessionId: session.id, recordId: records[2].id,
    }],
    createdAt: iso(), updatedAt: iso(),
    ...over,
  });

  const approved = await extraction.extract(memoryOf({}));
  check('approved extraction persists with normalized dedup tags',
    approved.tags.join(',') === 'performance' &&
      (await store.memories.getById(approved.id))?.tags.join(',') === 'performance');

  await expectError('REJECT extraction failing validateMemory (no sources)', DomainValidationError, () =>
    extraction.extract(memoryOf({ id: generateUuid7(), sources: [] })));

  await expectError('REJECT provenance citing unknown session', ValidationError, () =>
    extraction.extract(memoryOf({
      id: generateUuid7(),
      sources: [{ id: generateUuid7(), kind: 'raw_record', role: 'primary',
        sessionId: generateUuid7(), recordId: records[0].id }],
    })));

  await expectError('REJECT provenance citing wrong record for session', ValidationError, () =>
    extraction.extract(memoryOf({
      id: generateUuid7(),
      sources: [{ id: generateUuid7(), kind: 'raw_record', role: 'primary',
        sessionId: session.id, recordId: generateUuid7() }],
    })));

  await expectError('REJECT duplicate memory id', ValidationError, () =>
    extraction.extract(memoryOf({ id: approved.id })));

  await expectError('REJECT memory with unknown project', ValidationError, () =>
    extraction.extract(memoryOf({ id: generateUuid7(), projectId: generateUuid7() })));

  await expectError('REJECT memory with foreign feature', ValidationError, () =>
    extraction.extract(memoryOf({ id: generateUuid7(), featureIds: [generateUuid7()] })));

  // --- 4. Queries ------------------------------------------------------------------
  await extraction.extract(memoryOf({
    id: generateUuid7(), type: 'problem',
    title: 'Export dialog freezes on large files',
    content: 'UI blocks seconds during export.',
    summary: 'Export freeze problem.',
    tags: ['export'],
    sources: [{ id: generateUuid7(), kind: 'human_entry', role: 'primary' }],
  }));
  await extraction.extract(memoryOf({
    id: generateUuid7(), scope: 'global', projectId: null, featureIds: [],
    title: 'Prefer worker threads for CPU-heavy media work',
    content: 'Owner preference across projects.',
    summary: 'Global preference.',
    tags: ['workers'],
    sources: [{ id: generateUuid7(), kind: 'human_entry', role: 'primary' }],
  }));

  const byStatus = await queries.listMemories({ projectId: project.id, status: 'active' });
  check('query filters by project+status', byStatus.length === 2, `got ${byStatus.length}`);
  const byType = await queries.listMemories({ projectId: project.id, type: 'problem' });
  check('query filters by type', byType.length === 1 && byType[0].type === 'problem');
  const globalOnly = await queries.listMemories({ scope: 'global' });
  check('global scope query excludes project memories', globalOnly.every((m) => m.scope === 'global'));
  const tagged = await queries.listMemories({ tag: 'PeRfOrMaNcE ' });
  check('tag query normalizes input', tagged.length >= 1 && tagged.every((m) => m.tags.includes('performance')));

  // --- 5. Lifecycle transitions -------------------------------------------------------
  const target = byType[0];
  const invalidated = await lifecycle.applyTransition(target.id, 'invalidated', 'system');
  check('lifecycle transition persisted', invalidated.status === 'invalidated');

  await expectError('REJECT ai restore of invalidated truth', MemoryTransitionError, () =>
    lifecycle.applyTransition(target.id, 'active', 'ai'));
  const restored = await lifecycle.applyTransition(target.id, 'active', 'human');
  check('human restore allowed', restored.status === 'active');

  await expectError('REJECT self-transition (active -> active)', Error, () =>
    lifecycle.applyTransition(approved.id, 'active', 'human'));
  await expectError('REJECT transition of unknown memory', NotFoundError, () =>
    lifecycle.applyTransition(generateUuid7(), 'archived', 'human'));

  // --- 6. Supersedence flow -------------------------------------------------------------
  const successor = await extraction.extract(memoryOf({
    id: generateUuid7(),
    title: 'Move PNG encoding to a worker pool',
    content: 'Refined decision: use a pool of two workers.',
    summary: 'Worker-pool encoding.',
    tags: ['performance'],
  }));
  // Supersedence: successor -> predecessor; predecessor is currently active.
  const relationship = {
    id: generateUuid7(),
    type: 'supersedes' as const,
    sourceMemoryId: successor.id,
    targetMemoryId: approved.id,
    origin: 'human' as const,
    confidence: 1,
    createdAt: iso(),
  };
  await lifecycle.applySupersedence(relationship);
  const predecessorAfter = await store.memories.getById(approved.id);
  check('supersedence flips predecessor atomically', predecessorAfter?.status === 'superseded');
  const links = await store.relationships.listForMemory(successor.id);
  check('supersedence edge recorded', links.outgoing.some((r) => r.type === 'supersedes' && r.targetMemoryId === approved.id));

  // A third memory trying to supersede the already-superseded predecessor hits
  // the domain transition gate BEFORE any write (superseded -> superseded is illegal).
  // Human origin is required to reach the transition gate at all (the Phase 13
  // governance guard rejects non-human origins earlier); that guard is covered
  // by test:supersedence-governance.
  const third = await extraction.extract(memoryOf({
    id: generateUuid7(),
    title: 'Worker pool with adaptive sizing',
    content: 'Further refinement of the encoding decision.',
    summary: 'Adaptive worker pool.',
    tags: ['performance'],
  }));
  await expectError('REJECT superseding a non-active predecessor', MemoryTransitionError, () =>
    lifecycle.applySupersedence({
      id: generateUuid7(), type: 'supersedes',
      sourceMemoryId: third.id, targetMemoryId: approved.id,
      origin: 'human', confidence: 0.9, createdAt: iso(),
    }));

  // Reversed directional supersedence is blocked structurally by the database.
  await expectError('REJECT reversed supersedence edge', ConflictError, () =>
    lifecycle.applySupersedence({
      id: generateUuid7(), type: 'supersedes',
      sourceMemoryId: approved.id, targetMemoryId: successor.id,
      origin: 'human', confidence: 1, createdAt: iso(),
    }));

  await expectError('REJECT supersedence with wrong type', ConflictError, () =>
    lifecycle.applySupersedence({ ...relationship, id: generateUuid7(), type: 'related_to' }));

  console.log(failures.length === 0 ? '\nAPPLICATION VALIDATION: ALL PASS'
    : `\nAPPLICATION VALIDATION: ${failures.length} FAILURE(S)`);
  if (failures.length > 0) process.exitCode = 1;
}

main()
  .catch((error: Error) => {
    console.error(error.message);
    process.exitCode = 1;
  })
  .finally(() => closePool());
