/**
 * PHASE 11 REAL-WORLD VALIDATION — READ ONLY.
 * Reconstructs topic knowledge from genuinely captured sessions and checks the
 * evidence-first contract against real transcripts. Writes nothing.
 */
import { closePool, getConfig, getPool } from '../src/infrastructure/database/connection';
import { createPostgresStore } from '../src/infrastructure/database/repositories';
import { generateUuid7 } from '../src/infrastructure/uuid7';
import { MockSessionUnderstandingProvider } from '../src/infrastructure/llm/mockSessionUnderstandingProvider';
import { SessionUnderstandingOrchestrationService } from '../src/application/services/sessionUnderstandingOrchestrationService';
import { allTopicKnowledgeClaims } from '../src/application/services/topicKnowledgeAudit';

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
  console.log('PHASE 11 REAL-WORLD VALIDATION — READ ONLY');
  const baseline = {
    sessions: await count('SELECT count(*)::text AS count FROM sessions'),
    records: await count('SELECT count(*)::text AS count FROM raw_records'),
    memories: await count('SELECT count(*)::text AS count FROM memories'),
    embeddings: await count('SELECT count(*)::text AS count FROM memory_embeddings'),
  };

  const sessions = await getPool().query<{ id: string; title: string; semantic_count: number }>(
    `SELECT s.id, s.title, count(r.id)::int AS semantic_count
     FROM sessions s JOIN raw_records r ON r.session_id = s.id
     WHERE s.origin_tool IN ('opencode', 'grok-cli')
       AND r.author IN ('human', 'agent') AND length(trim(r.content)) > 0
     GROUP BY s.id, s.title
     HAVING count(r.id) >= 4
     ORDER BY max(r.occurred_at) DESC LIMIT 5`,
  );

  const totals = {
    sessions: 0,
    topics: 0,
    valid: 0,
    rejected: 0,
    artifacts: 0,
    claims: 0,
    unknown: 0,
    grounded: 0,
  };

  if (sessions.rows.length === 0) {
    check('a real multi-record session is available for read-only validation', false, 'no qualifying archived session observed');
  } else {
    const store = createPostgresStore();
    const orchestration = new SessionUnderstandingOrchestrationService(
      store,
      new MockSessionUnderstandingProvider(),
      () => generateUuid7(),
    );
    for (const session of sessions.rows) {
      const result = await orchestration.understand(session.id);
      const artifacts = result.topics.filter((topic) => topic.artifact !== undefined);
      totals.sessions += 1;
      totals.topics += result.topics.length;
      totals.valid += result.topics.filter((topic) => topic.status === 'valid').length;
      totals.rejected += result.topics.filter((topic) => topic.status === 'rejected').length;
      totals.artifacts += artifacts.length;
      console.log(
        `session=${session.id} title="${session.title.slice(0, 80)}" semanticRecords=${session.semantic_count} ` +
        `topics=${result.topics.length} artifacts=${artifacts.length} status=${result.status}`,
      );

      if (result.status !== 'success') {
        if (result.status === 'failed') {
          console.log(`  failure=${result.error?.kind} retryable=${result.error?.retryable}: ${result.error?.message ?? 'unknown'}`);
        } else {
          console.log(`  reason=${result.reason ?? 'unknown'}`);
        }
        check(
          `session ${session.id.slice(0, 13)}… reports an honest non-success state`,
          result.status === 'empty' || result.status === 'failed',
          `${result.status}: ${result.error?.message ?? result.reason ?? 'unknown'}`,
        );
        continue;
      }

      for (const topic of artifacts) {
        const artifact = topic.artifact!;
        const claims = allTopicKnowledgeClaims(artifact.knowledge);
        totals.claims += claims.length;
        totals.unknown += claims.filter((claim) => claim.epistemicStatus === 'unknown').length;
        const supporting = new Set(topic.supportingRecordIds);
        const grounded = claims.filter(
          (claim) => claim.epistemicStatus === 'unknown' || claim.evidenceRecordIds.length > 0,
        );
        totals.grounded += grounded.length;
        const withinBoundary = claims.every((claim) =>
          claim.evidenceRecordIds.every((id) => supporting.has(id)),
        );

        check(
          `topic ${artifact.artifactId.slice(0, 12)}… carries a versioned, hashed artifact`,
          artifact.artifactVersion === 2 &&
            artifact.artifactId.length === 64 &&
            artifact.topicId.length === 64 &&
            artifact.sourceFingerprint.length === 64 &&
            artifact.knowledgeHash.length === 64 &&
            artifact.documentHash.length === 64,
        );
        check(
          `topic ${artifact.artifactId.slice(0, 12)}… Markdown is application-generated and grounded`,
          topic.document === artifact.markdown &&
            artifact.markdown.startsWith('# ') &&
            artifact.markdown.includes('## Evidence / Provenance') &&
            topic.supportingRecordIds.every((id) => artifact.markdown.includes(id)) &&
            !artifact.markdown.includes('<script'),
        );
        check(
          `topic ${artifact.artifactId.slice(0, 12)}… evidence stays inside its own source boundary`,
          withinBoundary,
          JSON.stringify(claims.flatMap((claim) => claim.evidenceRecordIds).filter((id) => !supporting.has(id))),
        );
        check(
          `topic ${artifact.artifactId.slice(0, 12)}… coverage reconciles with its claims`,
          artifact.coverage.factCount + artifact.coverage.inferenceCount + artifact.coverage.unknownCount === artifact.coverage.claimCount &&
            claims.filter((claim) => claim.epistemicStatus === 'fact').length === artifact.coverage.factCount,
          JSON.stringify(artifact.coverage),
        );
        check(
          `topic ${artifact.artifactId.slice(0, 12)}… states findings and labels them epistemically`,
          claims.length > 0 && grounded.length === claims.length,
          `claims=${claims.length} grounded=${grounded.length}`,
        );
      }

      const regenerated = await orchestration.understand(session.id);
      check(
        `session ${session.id.slice(0, 13)}… regenerates deterministically from unchanged evidence`,
        regenerated.status === 'success' &&
          regenerated.topics.every((topic, index) => topic.artifact?.artifactId === result.topics[index]?.artifact?.artifactId),
      );
    }

    console.log(
      `totals: sessions=${totals.sessions} topics=${totals.topics} valid=${totals.valid} rejected=${totals.rejected} ` +
      `artifacts=${totals.artifacts} claims=${totals.claims} unknown=${totals.unknown}`,
    );
    check('real-world reconstruction produced at least one structured topic artifact', totals.artifacts > 0);
    check('every claim across real sessions is either grounded or explicitly unknown', totals.claims === totals.grounded, `${totals.grounded}/${totals.claims}`);
  }

  const final = {
    sessions: await count('SELECT count(*)::text AS count FROM sessions'),
    records: await count('SELECT count(*)::text AS count FROM raw_records'),
    memories: await count('SELECT count(*)::text AS count FROM memories'),
    embeddings: await count('SELECT count(*)::text AS count FROM memory_embeddings'),
  };
  check('real-world validation performs no canonical Memory writes', final.memories === baseline.memories, `${baseline.memories} -> ${final.memories}`);
  check('real-world validation performs no session or raw-record writes', final.sessions === baseline.sessions && final.records === baseline.records, `${baseline.sessions}/${baseline.records} -> ${final.sessions}/${final.records}`);
  check('real-world validation performs no embedding writes', final.embeddings === baseline.embeddings, `${baseline.embeddings} -> ${final.embeddings}`);
  if (failures > 0) process.exitCode = 1;
  console.log(
    failures === 0
      ? '\nPHASE 11 REAL-WORLD VALIDATION: ALL PASS (READ ONLY)'
      : `\nPHASE 11 REAL-WORLD VALIDATION: ${failures} FAILURE(S)`,
  );
}

main()
  .catch((error: Error) => {
    console.error(`Phase 11 real-world validation crashed: ${error.message}`);
    process.exitCode = 1;
  })
  .finally(() => closePool());
