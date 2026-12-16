/**
 * PHASE 12 REAL-WORLD VALIDATION — READ ONLY.
 *
 * Runs session synthesis over genuinely captured sessions and verifies that
 * every session-level conclusion traces back to a real Phase 11 artifact and
 * its real source records. Writes nothing to canonical knowledge.
 */
import { closePool, getConfig, getPool } from '../src/infrastructure/database/connection';
import { createPostgresStore } from '../src/infrastructure/database/repositories';
import { generateUuid7 } from '../src/infrastructure/uuid7';
import { MockSessionUnderstandingProvider } from '../src/infrastructure/llm/mockSessionUnderstandingProvider';
import { MockSessionSynthesisProvider } from '../src/infrastructure/llm/mockSessionSynthesisProvider';
import { SessionUnderstandingOrchestrationService } from '../src/application/services/sessionUnderstandingOrchestrationService';
import { SESSION_SYNTHESIS_PROMPT_VERSION } from '../src/application/services/sessionSynthesisService';
import { SESSION_KNOWLEDGE_ARTIFACT_VERSION } from '../src/application/services/sessionKnowledgeArtifact';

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
  console.log('PHASE 12 REAL-WORLD VALIDATION — READ ONLY');

  const baseline = {
    sessions: await count('SELECT count(*)::text AS count FROM sessions'),
    records: await count('SELECT count(*)::text AS count FROM raw_records'),
    memories: await count('SELECT count(*)::text AS count FROM memories'),
    embeddings: await count('SELECT count(*)::text AS count FROM memory_embeddings'),
    relationships: await count('SELECT count(*)::text AS count FROM memory_relationships'),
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
    topicArtifacts: 0,
    sessionArtifacts: 0,
    available: 0,
    partial: 0,
    nonSuccess: 0,
    relationships: 0,
    findings: 0,
    unknownClaims: 0,
    inferenceClaims: 0,
    factClaims: 0,
  };

  if (sessions.rows.length === 0) {
    check('a real multi-record session is available for read-only validation', false, 'no qualifying archived session observed');
  } else {
    const store = createPostgresStore();
    const orchestration = new SessionUnderstandingOrchestrationService(
      store,
      new MockSessionUnderstandingProvider(),
      () => generateUuid7(),
      undefined,
      undefined,
      new MockSessionSynthesisProvider(),
    );

    for (const session of sessions.rows) {
      const result = await orchestration.understand(session.id);
      const synthesis = result.sessionSynthesis;
      const topicArtifacts = result.topics.filter((topic) => topic.artifact !== undefined);
      totals.sessions += 1;
      totals.topics += result.topics.length;
      totals.topicArtifacts += topicArtifacts.length;

      console.log(
        `session=${session.id} title="${session.title.slice(0, 70)}" semanticRecords=${session.semantic_count} ` +
        `understand=${result.status} topics=${result.topics.length} topicArtifacts=${topicArtifacts.length} ` +
        `synthesis=${synthesis?.status ?? 'missing'}`,
      );

      if (result.status !== 'success') {
        totals.nonSuccess += 1;
        console.log(`  understandFailure=${result.error?.kind}: ${result.error?.message ?? result.reason ?? 'unknown'}`);
        check(
          `session ${session.id.slice(0, 13)}… reports an honest non-success state`,
          result.status === 'empty' || result.status === 'failed',
          `${result.status}:${result.error?.kind ?? result.reason ?? 'unknown'}`,
        );
        continue;
      }

      // Failure isolation: Phase 11 understanding must survive a Phase 12 problem.
      check(
        `session ${session.id.slice(0, 13)}… retains Phase 11 topic artifacts regardless of synthesis outcome`,
        result.topics.length > 0,
        `topics=${result.topics.length}`,
      );

      if (synthesis?.status !== 'available' && synthesis?.status !== 'partial') {
        totals.nonSuccess += 1;
        console.log(`  synthesisFailure=${synthesis?.error?.kind}: ${synthesis?.error?.message ?? synthesis?.reason ?? 'unknown'}`);
        check(
          `session ${session.id.slice(0, 13)}… reports an honest synthesis state`,
          synthesis?.status === 'failed' || synthesis?.status === 'unavailable' || synthesis?.status === 'skipped',
          String(synthesis?.status),
        );
        continue;
      }

      const artifact = synthesis.artifact!;
      totals.sessionArtifacts += 1;
      if (artifact.status === 'partial') totals.partial += 1; else totals.available += 1;

      // 1. Real Phase 11 artifacts are what gets consumed.
      const consumed = new Set(artifact.provenance.contributingArtifactIds);
      check(
        `session ${session.id.slice(0, 13)}… consumes only real Phase 11 artifacts`,
        consumed.size > 0 && [...consumed].every((id) => topicArtifacts.some((topic) => topic.artifact!.artifactId === id)),
        `${consumed.size} consumed / ${topicArtifacts.length} available`,
      );

      // 2. Provenance matches the contributing artifacts exactly.
      check(
        `session ${session.id.slice(0, 13)}… provenance matches contributing artifact ids, versions, and hashes`,
        artifact.provenance.topicArtifactVersions.length === consumed.size &&
        artifact.provenance.topicArtifactVersions.every((entry) => {
          const source = topicArtifacts.find((topic) => topic.artifact!.artifactId === entry.artifactId)?.artifact;
          return source !== undefined &&
            source.topicId === entry.topicId &&
            source.artifactVersion === entry.artifactVersion &&
            source.sourceFingerprint === entry.sourceFingerprint &&
            source.knowledgeHash === entry.knowledgeHash &&
            source.documentHash === entry.documentHash;
        }),
      );

      // 3. Session identity is deterministic and versioned.
      check(
        `session ${session.id.slice(0, 13)}… produces a versioned, hashed session artifact`,
        artifact.artifactVersion === SESSION_KNOWLEDGE_ARTIFACT_VERSION &&
        /^[a-f0-9]{64}$/.test(artifact.artifactId) &&
        /^[a-f0-9]{64}$/.test(artifact.provenance.sourceFingerprint) &&
        /^[a-f0-9]{64}$/.test(artifact.provenance.documentHash),
        `v${artifact.artifactVersion}`,
      );

      // 4. The document is application-rendered, never provider-authored.
      check(
        `session ${session.id.slice(0, 13)}… document is application-rendered and free of executable HTML`,
        artifact.markdown.startsWith('# ') &&
        artifact.markdown.includes('## Executive Summary') &&
        !/<script|<iframe/i.test(artifact.markdown),
      );

      // 5. Coverage is truthful — never claims more topics than it consumed.
      const coverage = synthesis.coverage;
      check(
        `session ${session.id.slice(0, 13)}… coverage is truthful`,
        coverage.includedCount === artifact.provenance.contributingTopicIds.length &&
        coverage.includedCount <= coverage.artifactCount &&
        coverage.artifactCount <= coverage.topicCount &&
        (coverage.omittedCount > 0 ? coverage.reason !== undefined : true),
        JSON.stringify(coverage),
      );

      // 6. Every session-level claim traces to real source records of a real topic.
      const structure = artifact.structure;
      const topicIdSet = new Set(artifact.provenance.contributingTopicIds);
      const recordOwner = new Map<string, Set<string>>();
      for (const version of artifact.provenance.topicArtifactVersions) {
        const source = topicArtifacts.find((topic) => topic.artifact!.artifactId === version.artifactId)?.artifact;
        for (const recordId of source?.sourceRecordIds ?? []) {
          const owners = recordOwner.get(recordId) ?? new Set<string>();
          owners.add(version.topicId);
          recordOwner.set(recordId, owners);
        }
      }
      const allClaims = [
        ...structure.majorFindings, ...structure.businessRules, ...structure.dependencies,
        ...structure.constraints, ...structure.openQuestions, ...structure.validationEvidence,
        ...structure.reusableKnowledge, ...structure.topicRelationships,
      ];
      totals.relationships += structure.topicRelationships.length;
      totals.findings += structure.majorFindings.length;
      for (const claim of allClaims) {
        if (claim.epistemicStatus === 'unknown') totals.unknownClaims += 1;
        else if (claim.epistemicStatus === 'inference') totals.inferenceClaims += 1;
        else totals.factClaims += 1;
      }
      check(
        `session ${session.id.slice(0, 13)}… every claim uses the fact/inference/unknown vocabulary`,
        allClaims.every((claim) => ['fact', 'inference', 'unknown'].includes(claim.epistemicStatus)),
      );
      check(
        `session ${session.id.slice(0, 13)}… every non-unknown claim cites real topic evidence`,
        allClaims.every((claim) => {
          if (claim.epistemicStatus === 'unknown') return true;
          return claim.evidence.length > 0 &&
            claim.evidence.every((ref) => ref.topicIds.every((id) => topicIdSet.has(id))) &&
            claim.evidence.some((ref) => ref.sourceRecordIds.length > 0);
        }),
        `${allClaims.length} claims`,
      );
      check(
        `session ${session.id.slice(0, 13)}… every cited source record belongs to a contributing topic`,
        allClaims.every((claim) => claim.evidence.every((ref) =>
          ref.sourceRecordIds.every((recordId) => recordOwner.has(recordId)))),
      );
      check(
        `session ${session.id.slice(0, 13)}… relationships are directional, distinct, and evidence-backed`,
        structure.topicRelationships.every((relationship) =>
          relationship.fromTopicId !== relationship.toTopicId &&
          topicIdSet.has(relationship.fromTopicId) &&
          topicIdSet.has(relationship.toTopicId) &&
          relationship.evidence.length > 0),
        `${structure.topicRelationships.length} relationships`,
      );

      // 7. Session intent is never invented.
      check(
        `session ${session.id.slice(0, 13)}… session intent is epistemically labelled`,
        ['fact', 'inference', 'unknown'].includes(structure.sessionIntent.epistemicStatus) &&
        !(structure.sessionIntent.category === 'unknown' && structure.sessionIntent.epistemicStatus === 'fact'),
        `${structure.sessionIntent.category}/${structure.sessionIntent.epistemicStatus}`,
      );

      // 8. Regeneration is deterministic.
      const regenerated = await orchestration.understand(session.id);
      check(
        `session ${session.id.slice(0, 13)}… regenerates the same session artifact from unchanged evidence`,
        regenerated.sessionSynthesis?.artifact?.artifactId === artifact.artifactId,
      );
    }

    console.log(
      `totals: sessions=${totals.sessions} topics=${totals.topics} topicArtifacts=${totals.topicArtifacts} ` +
      `sessionArtifacts=${totals.sessionArtifacts} available=${totals.available} partial=${totals.partial} ` +
      `nonSuccess=${totals.nonSuccess} relationships=${totals.relationships} findings=${totals.findings} ` +
      `facts=${totals.factClaims} inferences=${totals.inferenceClaims} unknowns=${totals.unknownClaims}`,
    );
    check('real-world synthesis produced at least one validated session artifact', totals.sessionArtifacts > 0);
    check('real-world synthesis used the expected prompt version', SESSION_SYNTHESIS_PROMPT_VERSION === 'phase12-session-synthesis-v2');
  }

  const final = {
    sessions: await count('SELECT count(*)::text AS count FROM sessions'),
    records: await count('SELECT count(*)::text AS count FROM raw_records'),
    memories: await count('SELECT count(*)::text AS count FROM memories'),
    embeddings: await count('SELECT count(*)::text AS count FROM memory_embeddings'),
    relationships: await count('SELECT count(*)::text AS count FROM memory_relationships'),
  };
  check('real-world validation performs no canonical Memory writes', final.memories === baseline.memories, `${baseline.memories} -> ${final.memories}`);
  check('real-world validation performs no Memory relationship writes', final.relationships === baseline.relationships, `${baseline.relationships} -> ${final.relationships}`);
  check('real-world validation performs no session or raw-record writes', final.sessions === baseline.sessions && final.records === baseline.records, `${baseline.sessions}/${baseline.records} -> ${final.sessions}/${final.records}`);
  check('real-world validation performs no embedding writes', final.embeddings === baseline.embeddings, `${baseline.embeddings} -> ${final.embeddings}`);

  if (failures > 0) process.exitCode = 1;
  console.log(
    failures === 0
      ? '\nPHASE 12 REAL-WORLD VALIDATION: ALL PASS (READ ONLY)'
      : `\nPHASE 12 REAL-WORLD VALIDATION: ${failures} FAILURE(S)`,
  );
}

main()
  .catch((error: Error) => {
    console.error(`Phase 12 real-world validation crashed: ${error.message}`);
    process.exitCode = 1;
  })
  .finally(() => closePool());
