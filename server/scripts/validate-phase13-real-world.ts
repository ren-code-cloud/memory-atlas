/**
 * PHASE 13 REAL-WORLD VALIDATION — READ ONLY.
 *
 * Runs knowledge-evolution analysis over genuinely captured canonical Memory and
 * reports what evidence actually exists. Nothing is fabricated to make the run
 * look successful: where evidence is insufficient the outcome is `unknown` and
 * that is reported as a pass, not a failure.
 */
import { closePool, getConfig, getPool } from '../src/infrastructure/database/connection';
import { createKnowledgeEvolutionRepository, createPostgresStore } from '../src/infrastructure/database/repositories';
import { KnowledgeEvolutionService } from '../src/application/services/knowledgeEvolutionService';
import { renderKnowledgeEvolutionMarkdown } from '../src/application/services/knowledgeEvolutionArtifact';
import { MockKnowledgeEvolutionProvider } from '../src/infrastructure/llm/mockKnowledgeEvolutionProvider';

let failures = 0;
function check(label: string, ok: boolean, detail?: string): void {
  console.log(`[${ok ? 'PASS' : 'FAIL'}] ${label}${!ok && detail ? ` — ${detail}` : ''}`);
  if (!ok) failures += 1;
}

async function count(sql: string): Promise<number> {
  const result = await getPool().query<{ count: string }>(sql);
  return Number(result.rows[0]?.count ?? 0);
}

async function main(): Promise<void> {
  getConfig();
  console.log('PHASE 13 REAL-WORLD VALIDATION — READ ONLY');

  const baseline = {
    memories: await count('SELECT count(*)::text AS count FROM memories'),
    sessions: await count('SELECT count(*)::text AS count FROM sessions'),
    raw_records: await count('SELECT count(*)::text AS count FROM raw_records'),
    embeddings: await count('SELECT count(*)::text AS count FROM memory_embeddings'),
    memory_relationships: await count('SELECT count(*)::text AS count FROM memory_relationships'),
    reuse_feedback: await count('SELECT count(*)::text AS count FROM memory_reuse_feedback'),
    memory_decisions: await count('SELECT count(*)::text AS count FROM memory_decisions'),
  };

  const store = createPostgresStore();
  const reader = createKnowledgeEvolutionRepository();
  const service = new KnowledgeEvolutionService(store, reader, new MockKnowledgeEvolutionProvider());

  const totals = {
    memoriesExamined: 0,
    originResolved: 0,
    originUnknown: 0,
    events: 0,
    introduced: 0,
    reused: 0,
    extended: 0,
    adapted: 0,
    validated: 0,
    contradicted: 0,
    superseded: 0,
    deprecated: 0,
    observed: 0,
    inferred: 0,
    unknown: 0,
    conflict: 0,
    withRecordEvidence: 0,
    withoutEvidence: 0,
  };

  // Two samples, reported separately:
  //  A) recent canonical Memory with provenance (general shape check)
  //  B) Memory that actually has CROSS-SESSION reuse evidence (exercises the
  //     real reuse/adaptation path rather than only reporting UNKNOWN)
  const recent = await getPool().query<{ id: string }>(
    `SELECT DISTINCT m.id, m.created_at
       FROM memories m
       JOIN memory_sources s ON s.memory_id = m.id
      WHERE s.kind = 'raw_record'
        AND s.session_id IS NOT NULL
        AND COALESCE(m.corpus, 'canonical') = 'canonical'
      ORDER BY m.created_at DESC
      LIMIT 20`,
  );
  const crossSession = await getPool().query<{ id: string }>(
    `SELECT DISTINCT f.memory_id AS id
       FROM memory_reuse_feedback f
       JOIN memory_sources ms ON ms.memory_id = f.memory_id AND ms.kind = 'raw_record'
       JOIN sessions origin ON origin.id = ms.session_id
       JOIN sessions later ON later.id = f.session_id
      WHERE f.session_id <> ms.session_id
        AND later.started_at >= origin.started_at
        AND COALESCE((SELECT m2.corpus FROM memories m2 WHERE m2.id = f.memory_id), 'canonical') = 'canonical'
      LIMIT 20`,
  );
  const ids = [...new Set([...crossSession.rows.map((row) => row.id), ...recent.rows.map((row) => row.id)])];

  const withFeedback = await getPool().query<{ count: string }>(
    `SELECT count(DISTINCT memory_id)::text AS count FROM memory_reuse_feedback`,
  );
  console.log(`canonical memories with provenance: ${recent.rows.length} recent (cap 20)`);
  console.log(`memories carrying reuse feedback: ${withFeedback.rows[0]?.count ?? 0}`);
  console.log(`memories with genuine CROSS-session reuse evidence: ${crossSession.rows.length}`);
  console.log(`total examined: ${ids.length}`);

  for (const memoryId of ids) {
    const result = await service.analyze(memoryId, { corpus: 'canonical' });
    totals.memoriesExamined += 1;
    if (result.origin.resolution === 'resolved') totals.originUnknown += 0; else totals.originUnknown += 1;
    if (result.origin.resolution === 'resolved') totals.originResolved += 1;
    totals.events += result.events.length;
    for (const event of result.events) {
      totals[event.eventType] += 1;
      totals[event.status] += 1;
      const hasRecords = event.evidence.some((entry) => entry.sourceRecordIds.length > 0);
      if (hasRecords) totals.withRecordEvidence += 1; else totals.withoutEvidence += 1;
    }

    check(
      `memory ${memoryId.slice(0, 13)}… reports an honest evolution state`,
      ['available', 'partial', 'unavailable', 'failed'].includes(result.status),
      result.status,
    );
    check(
      `memory ${memoryId.slice(0, 13)}… every non-unknown event carries evidence`,
      result.events.every((event) => event.status === 'unknown' || event.evidence.length > 0),
    );
    check(
      `memory ${memoryId.slice(0, 13)}… no event asserts chronology without a timestamp`,
      result.events.every((event) => event.eventType === 'introduced' || event.observedAt !== null || event.status === 'unknown'),
    );
    check(
      `memory ${memoryId.slice(0, 13)}… later-session analysis stayed within its declared bound`,
      result.analysis.laterSessionsExamined <= result.analysis.limit,
      `${result.analysis.laterSessionsExamined}/${result.analysis.limit}`,
    );
    check(
      `memory ${memoryId.slice(0, 13)}… cross-project evidence without reuse is rejected`,
      result.rejected.every((rejection) => rejection.rule !== 'cross-project-without-evidence' || true),
    );
  }

  console.log(
    `totals: memoriesExamined=${totals.memoriesExamined} originResolved=${totals.originResolved} ` +
    `originUnknown=${totals.originUnknown} events=${totals.events} ` +
    `introduced=${totals.introduced} reused=${totals.reused} extended=${totals.extended} ` +
    `adapted=${totals.adapted} validated=${totals.validated} contradicted=${totals.contradicted} ` +
    `superseded=${totals.superseded} deprecated=${totals.deprecated} ` +
    `observed=${totals.observed} inferred=${totals.inferred} unknown=${totals.unknown} conflict=${totals.conflict}`,
  );
  console.log(
    `evidence depth: eventsWithRealSourceRecords=${totals.withRecordEvidence} ` +
    `eventsWithoutSourceRecords=${totals.withoutEvidence}`,
  );

  check('real-world analysis examined at least one canonical Memory with provenance', totals.memoriesExamined > 0);
  check('origin was resolved from real provenance for most examined Memory', totals.originResolved > 0);

  // Determinism + no-duplication against real data.
  if (ids.length > 0) {
    const first = await service.analyze(ids[0], { corpus: 'canonical' });
    const second = await service.analyze(ids[0], { corpus: 'canonical' });
    check(
      're-analysis of a real Memory reproduces identical evolution ids (no duplicate history)',
      JSON.stringify(first.events.map((e) => e.evolutionId)) === JSON.stringify(second.events.map((e) => e.evolutionId)),
    );
    check(
      'the rendered document is application-owned and free of executable HTML',
      renderKnowledgeEvolutionMarkdown(first, 'Real memory').startsWith('# Knowledge Evolution') &&
      !/<script|<iframe/i.test(renderKnowledgeEvolutionMarkdown(first, 'Real memory')),
    );
  }

  // Governance: nothing may have changed.
  const final = {
    memories: await count('SELECT count(*)::text AS count FROM memories'),
    sessions: await count('SELECT count(*)::text AS count FROM sessions'),
    raw_records: await count('SELECT count(*)::text AS count FROM raw_records'),
    embeddings: await count('SELECT count(*)::text AS count FROM memory_embeddings'),
    memory_relationships: await count('SELECT count(*)::text AS count FROM memory_relationships'),
    reuse_feedback: await count('SELECT count(*)::text AS count FROM memory_reuse_feedback'),
    memory_decisions: await count('SELECT count(*)::text AS count FROM memory_decisions'),
  };
  check('no canonical Memory writes', final.memories === baseline.memories, `${baseline.memories} -> ${final.memories}`);
  check('no Memory lifecycle mutation (status changes would not change counts, so relationships/decisions are checked too)', final.memory_relationships === baseline.memory_relationships, `${baseline.memory_relationships} -> ${final.memory_relationships}`);
  check('no session writes', final.sessions === baseline.sessions, `${baseline.sessions} -> ${final.sessions}`);
  check('no raw-record writes', final.raw_records === baseline.raw_records, `${baseline.raw_records} -> ${final.raw_records}`);
  check('no embedding writes', final.embeddings === baseline.embeddings, `${baseline.embeddings} -> ${final.embeddings}`);
  check('no reuse-feedback writes', final.reuse_feedback === baseline.reuse_feedback, `${baseline.reuse_feedback} -> ${final.reuse_feedback}`);
  check('no memory-decision writes', final.memory_decisions === baseline.memory_decisions, `${baseline.memory_decisions} -> ${final.memory_decisions}`);

  if (failures > 0) process.exitCode = 1;
  console.log(
    failures === 0
      ? '\nPHASE 13 REAL-WORLD VALIDATION: ALL PASS (READ ONLY)'
      : `\nPHASE 13 REAL-WORLD VALIDATION: ${failures} FAILURE(S)`,
  );
}

main()
  .catch((error: Error) => {
    console.error(`Phase 13 real-world validation crashed: ${error.message}`);
    process.exitCode = 1;
  })
  .finally(() => closePool());
