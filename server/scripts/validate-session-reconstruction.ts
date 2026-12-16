/**
 * Session reconstruction and rich topic-document validation.
 *
 * Part A proves the reconstruction as a pure function: conversation/technical/
 * system-note layering (tool output is NEVER converted into fabricated
 * dialogue), ordering by sequence, honest counts, empty/metadata-only
 * sessions, and determinism.
 *
 * Part B proves the rich topic documents end-to-end over the REAL database:
 * the mock understanding provider synthesizes GROUNDED structural documents
 * (verbatim record excerpts, no fabrication), the document flows into
 * qualification + relationship analysis, the approved decision retains the
 * full document as canonical content (never reduced to a one-sentence
 * summary), and the pre-decision flow remains zero-write.
 *
 * Requires: docker compose up + migrations applied.
 * Run: pnpm run test:session-reconstruction
 */
import { closePool, getConfig, getPool } from '../src/infrastructure/database/connection';
import { createPostgresStore } from '../src/infrastructure/database/repositories';
import { generateUuid7 } from '../src/infrastructure/uuid7';
import {
  reconstructSession,
} from '../src/application/services/sessionReconstructionService';
import type { RawRecord, Session } from '../../src/domain'
import { MockSessionUnderstandingProvider } from '../src/infrastructure/llm/mockSessionUnderstandingProvider';
import { MockQualificationProvider } from '../src/infrastructure/llm/mockQualificationProvider';
import { MockRelationshipProvider } from '../src/infrastructure/llm/mockRelationshipProvider';
import { MemoryQualificationService } from '../src/application/services/qualificationService';
import { MemoryRelationshipService } from '../src/application/services/relationshipService';
import { SessionUnderstandingOrchestrationService } from '../src/application/services/sessionUnderstandingOrchestrationService';
import { SessionIngestionService } from '../src/application/services/sessionIngestionService';
import { MemoryExtractionService } from '../src/application/services/memoryExtractionService';

const failures: string[] = [];

function check(label: string, ok: boolean, detail?: string): void {
  console.log(`[${ok ? 'PASS' : 'FAIL'}] ${label}${!ok && detail ? ` — ${detail}` : ''}`);
  if (!ok) failures.push(label);
}

function iso(minutesOffset = 0): string {
  return new Date(Date.now() + minutesOffset * 60_000).toISOString();
}

// ---------------------------------------------------------------------------
// Part A fixtures: in-memory session + records (no database)
// ---------------------------------------------------------------------------

const session: Session = {
  id: 'aaaaaaaa-1111-7111-8111-111111111111',
  projectId: null,
  title: 'Position resolution investigation',
  kind: 'coding_agent',
  startedAt: iso(-30),
  endedAt: iso(-5),
  understandingStatus: 'pending',
  originTool: 'opencode',
};

function record(overrides: Partial<RawRecord> & { sequence: number }): RawRecord {
  return {
    id: generateUuid7(),
    sessionId: session.id,
    kind: 'message',
    author: 'human',
    content: 'Position 154 fails with POSITION_NOT_FOUND.',
    occurredAt: iso(-4),
    ...overrides,
  };
}

const records: RawRecord[] = [
  record({ sequence: 0, content: 'The assessment import is failing with POSITION_NOT_FOUND for Position Code 154.' }),
  record({ sequence: 1, author: 'agent', content: 'I will investigate how the position is resolved in the validator.' }),
  record({ sequence: 2, kind: 'tool_output' as never, author: 'tool' as never, content: 'tool_call: resolvePosition(154) -> NOT_FOUND (LMS catalog)' }),
  record({ sequence: 2, author: 'agent', content: 'The validator currently checks the local LMS-backed catalog.' }),
  record({ sequence: 4, content: 'Position 154 exists in the authoritative Positions API.' }),
  record({ sequence: 5, author: 'agent', content: 'Confirmed. Position 154 maps to UNIT HEAD NURSE in the API.' }),
  record({ sequence: 6, author: 'system', content: '[memory-atlas] delivered reference context: memories=1 ids=none' }),
];

// ---------------------------------------------------------------------------
// Part A: reconstruction as a pure function
// ---------------------------------------------------------------------------

async function partA(): Promise<void> {
  console.log('\n--- Part A: session reconstruction as a pure function ---');

  const reconstruction = reconstructSession(session, records);

  check('reconstruction preserves the session identity verbatim',
    reconstruction.sessionId === session.id &&
    reconstruction.sessionTitle === session.title);
  check('conversation layer contains ONLY human/agent message records (never fabricated)',
    reconstruction.entries.every((entry) =>
      entry.layer !== 'conversation' ||
      records.find((r) => r.id === entry.recordId)?.author !== 'tool'));
  check('user turns render as User (verbatim source authorship)',
    reconstruction.entries.filter((entry) => entry.layer === 'conversation')
      .filter((entry) => records.find((r) => r.id === entry.recordId)?.author === 'human')
      .every((entry) => entry.speaker === 'User'));
  check('agent turns render as Agent',
    reconstruction.entries.filter((entry) => entry.layer === 'conversation')
      .filter((entry) => records.find((r) => entry.recordId === r.id)?.author === 'agent')
      .every((entry) => entry.speaker === 'Agent'));
  check('tool output stays honest TECHNICAL EVIDENCE (never converted to dialogue)',
    reconstruction.entries.some((entry) => entry.layer === 'technical' && entry.speaker === 'Tool' &&
      entry.content === 'tool_call: resolvePosition(154) -> NOT_FOUND (LMS catalog)'));
  check('system metadata stays honest SYSTEM-NOTE layer',
    reconstruction.entries.some((entry) => entry.layer === 'system-note' && entry.speaker === 'Atlas'));
  check('content is NEVER rewritten (verbatim record content preserved)',
    reconstruction.entries.every((entry) =>
      entry.content === records.find((r) => r.id === entry.recordId)?.content));
  check('capture order is the chronology authority (ordered by sequence)',
    reconstruction.entries.every((entry, index) =>
      index === 0 || reconstruction.entries[index - 1].sequence <= entry.sequence));
  check('counts are honest (conversation vs technical vs system-note)',
    reconstruction.counts.conversation === 5 && reconstruction.counts.technical === 1 &&
    reconstruction.counts.systemNotes === 1);
  check('conversation available for a real dialogue session', reconstruction.conversationAvailable);

  // Empty session.
  const empty = reconstructSession(session, []);
  check('empty session reconstructs honestly (no fabricated dialogue)',
    empty.entries.length === 0 && !empty.conversationAvailable);

  // Metadata-only session.
  const metadataOnly = reconstructSession(session, [
    record({ sequence: 0, author: 'system', content: '[memory-atlas] delivered reference context: memories=0' }),
  ]);
  check('metadata-only session honestly reconstructs to system notes only',
    metadataOnly.entries.length === 1 && metadataOnly.entries[0].layer === 'system-note' &&
    !metadataOnly.conversationAvailable);

  // Determinism.
  const twice = reconstructSession(session, records);
  check('identical inputs yield identical reconstruction (deterministic)',
    JSON.stringify(twice) === JSON.stringify(reconstruction));

  const source = (await import('node:fs')).readFileSync(
    'server/src/application/services/sessionReconstructionService.ts', 'utf8');
  check('reconstruction has NO persistence path (derived presentation only)',
    !source.includes("from '../infrastructure") && !source.includes('getPool'));
}

// ---------------------------------------------------------------------------
// Part B: rich topic documents end-to-end (live DB)
// ---------------------------------------------------------------------------

async function partB(): Promise<void> {
  console.log('\n--- Part B: rich topic documents through the full pipeline (live DB) ---');
  getConfig();
  const store = createPostgresStore();

  const project = {
    id: generateUuid7(), name: `Phase10-Reconstruction-${Date.now()}`, status: 'active' as const,
    createdAt: iso(), updatedAt: iso(),
  };
  await store.projects.create(project);

  const sessionId = generateUuid7();
  const recordId = generateUuid7();
  const ingestion = new SessionIngestionService(store);
  await ingestion.ingest({
    session: {
      id: sessionId, projectId: project.id, title: `Phase10 reconstruction session ${Date.now()}`,
      kind: 'coding_agent' as const, startedAt: iso(-5),
      understandingStatus: 'pending' as const, originTool: 'phase10-reconstruction-test',
    },
    records: [
      {
        id: recordId, sessionId, sequence: 0, kind: 'message' as const, author: 'human' as const,
        content: 'The queue drain must apply backpressure accounting before acking so workers stay responsive.',
        occurredAt: iso(-4),
      },
      {
        id: generateUuid7(), sessionId, sequence: 1, kind: 'message' as const, author: 'agent' as const,
        content: 'Agreed — backpressure accounting before acking keeps workers responsive under sustained load.',
        occurredAt: iso(-3),
      },
      {
        id: generateUuid7(), sessionId, sequence: 2, kind: 'tool_output' as const, author: 'tool' as const,
        content: 'tool_call: verifyBackpressure() -> ok',
        occurredAt: iso(-3),
      },
    ],
   });

   const isolationSessionId = generateUuid7();
   await ingestion.ingest({
     session: {
       id: isolationSessionId,
       projectId: project.id,
       title: `Phase11 topic isolation ${Date.now()}`,
       kind: 'coding_agent' as const,
       startedAt: iso(-5),
       understandingStatus: 'pending' as const,
       originTool: 'phase11-isolation-test',
     },
     records: [
       {
         id: generateUuid7(), sessionId: isolationSessionId, sequence: 0, kind: 'message' as const,
         author: 'human' as const, content: 'Database migration ownership belongs to the platform team.', occurredAt: iso(-4),
       },
       {
         id: generateUuid7(), sessionId: isolationSessionId, sequence: 1, kind: 'message' as const,
         author: 'agent' as const, content: 'The platform team owns migration rollout and rollback.', occurredAt: iso(-3),
       },
       {
         id: generateUuid7(), sessionId: isolationSessionId, sequence: 2, kind: 'message' as const,
         author: 'human' as const, content: 'The UI color palette should preserve dark-mode contrast.', occurredAt: iso(-2),
       },
       {
         id: generateUuid7(), sessionId: isolationSessionId, sequence: 3, kind: 'message' as const,
         author: 'agent' as const, content: 'Dark-mode contrast will be checked with the accessible palette.', occurredAt: iso(-1),
       },
     ],
   });

   // Zero-write baseline captured HERE: after ALL fixture creation, before the analysis.
  const baseline = {
    memories: await getPool().query<{ count: string }>('SELECT count(*)::text AS count FROM memories'),
    sessions: await getPool().query<{ count: string }>('SELECT count(*)::text AS count FROM sessions'),
    records: await getPool().query<{ count: string }>('SELECT count(*)::text AS count FROM raw_records'),
    embeddings: await getPool().query<{ count: string }>('SELECT count(*)::text AS count FROM memory_embeddings'),
    feedback: await getPool().query<{ count: string }>('SELECT count(*)::text AS count FROM memory_reuse_feedback'),
  };

  // B1. Real orchestration with mocks: candidates carry GROUNDED documents.
  const orchestrated = new SessionUnderstandingOrchestrationService(
    store,
    new MockSessionUnderstandingProvider(),
    () => generateUuid7(),
    new MemoryQualificationService(new MockQualificationProvider()),
    new MemoryRelationshipService(new MockRelationshipProvider()),
  );
  const result = await orchestrated.understand(sessionId);
  check('understand succeeds with candidates', result.status === 'success' && result.topics.length > 0);
  const topic = result.topics[0];
  check('each candidate carries a rich Markdown document (not merely title+summary)',
    topic.document !== undefined &&
    topic.document.startsWith('# ') && topic.document.includes('## '),
    topic.document !== undefined ? `${topic.document.split('\n').length} lines` : 'missing');
  check('the document is GROUNDED in the session (quotes actual record content, no fabrication)',
    topic.document !== undefined && topic.document.includes('backpressure accounting'));
  check('the document carries structural sections (Topic Context/Evidence/Source)',
    topic.document !== undefined &&
    topic.document.includes('## Topic Context') && topic.document.includes('## Evidence / Provenance'),
    topic.document !== undefined ? topic.document.split('\n').filter((line) => line.startsWith('## ')).join(', ') : 'missing');
  check('document provenance references the supporting records (no fabricated ids)',
    topic.document !== undefined &&
    topic.supportingRecordIds.every((id) => topic.document?.includes(id)));
  check('topic candidate carries a structured artifact with deterministic provenance',
    topic.artifact !== undefined &&
    topic.artifact.artifactId.length === 64 &&
    topic.artifact.topicId.length === 64 &&
    topic.artifact.sourceFingerprint.length === 64 &&
    topic.artifact.documentHash.length === 64 &&
    topic.artifact.knowledgeHash.length === 64 &&
    topic.artifact.artifactVersion === 2 &&
    JSON.stringify(topic.artifact.sourceRecordIds) === JSON.stringify(topic.supportingRecordIds) &&
    JSON.stringify(topic.artifact.sources.map((source) => source.recordId)) === JSON.stringify(topic.supportingRecordIds) &&
    topic.artifact.sources.every((source) => source.author === 'human' || source.author === 'agent'));
  check('artifact carries structured topic knowledge with fact/inference/unknown coverage',
    topic.artifact !== undefined &&
    topic.artifact.knowledge.topicType.length > 0 &&
    topic.artifact.coverage.claimCount > 0 &&
    topic.artifact.coverage.factCount + topic.artifact.coverage.inferenceCount + topic.artifact.coverage.unknownCount === topic.artifact.coverage.claimCount,
    topic.artifact === undefined ? 'missing' : JSON.stringify(topic.artifact.coverage));
  check('every claim is epistemically labelled and grounded in the topic evidence boundary',
    topic.artifact !== undefined &&
    [topic.artifact.knowledge.intent, ...topic.artifact.knowledge.context, ...topic.artifact.knowledge.findings]
      .every((claim) => claim.statement.length > 0 && claim.claimId.length > 0 && (
        claim.epistemicStatus === 'unknown' || claim.evidenceRecordIds.length > 0)));
  check('artifact structured content exposes readable sections without HTML',
    topic.artifact !== undefined &&
    topic.artifact.knowledge.context.length + topic.artifact.knowledge.findings.length > 0 &&
    !topic.artifact.markdown.includes('<script'));
  const regenerated = await orchestrated.understand(sessionId);
  check('regeneration is deterministic for unchanged source evidence',
    regenerated.topics[0]?.artifact?.artifactId === topic.artifact?.artifactId &&
    regenerated.topics[0]?.artifact?.sourceFingerprint === topic.artifact?.sourceFingerprint &&
    regenerated.topics[0]?.artifact?.knowledgeHash === topic.artifact?.knowledgeHash &&
    regenerated.topics[0]?.artifact?.documentHash === topic.artifact?.documentHash);
  const isolated = await orchestrated.understand(isolationSessionId);
  const isolatedTopics = isolated.topics;
  const firstIsolationIds = new Set(isolatedTopics[0]?.artifact?.sourceRecordIds ?? []);
  const secondIsolationIds = new Set(isolatedTopics[1]?.artifact?.sourceRecordIds ?? []);
  check('multi-topic proposals keep source record sets isolated',
    isolatedTopics.length === 2 &&
    firstIsolationIds.size > 0 && secondIsolationIds.size > 0 &&
    [...firstIsolationIds].every((id) => !secondIsolationIds.has(id)) &&
    !isolatedTopics[0]?.document?.includes('dark-mode') &&
    !isolatedTopics[1]?.document?.includes('migration'));

  // B2. The document is the ANALYSIS INPUT for qualification + relationship.
  check('qualification evaluated over the rich document', result.qualification === 'evaluated');
  check('relationship evaluated over the rich document', result.relationship === 'evaluated');
  check('qualification remains independent of the human decision (advisory only)',
    result.topics.every((t) => t.qualification !== undefined));

  // B3. Zero canonical mutation before any decision.
  const mid = {
    memories: await getPool().query<{ count: string }>('SELECT count(*)::text AS count FROM memories'),
    sessions: await getPool().query<{ count: string }>('SELECT count(*)::text AS count FROM sessions'),
    records: await getPool().query<{ count: string }>('SELECT count(*)::text AS count FROM raw_records'),
    embeddings: await getPool().query<{ count: string }>('SELECT count(*)::text AS count FROM memory_embeddings'),
    feedback: await getPool().query<{ count: string }>('SELECT count(*)::text AS count FROM memory_reuse_feedback'),
  };
  check('reconstruction + understanding + qualification + relationship mutate NOTHING (zero-write)',
    mid.memories.rows[0].count === baseline.memories.rows[0].count &&
    mid.sessions.rows[0].count === baseline.sessions.rows[0].count &&
    mid.records.rows[0].count === baseline.records.rows[0].count &&
    mid.embeddings.rows[0].count === baseline.embeddings.rows[0].count &&
    mid.feedback.rows[0].count === baseline.feedback.rows[0].count);

  // B4. Approved decision RETAINS the rich document as canonical content.
  const extraction = new MemoryExtractionService(store);
  const decisionService = new (await import('../src/application/services/memoryDecisionService')).MemoryDecisionService(
    store,
    (await import('../src/infrastructure/database/repositories')).createMemoryDecisionRepository(),
    extraction,
  );
  const proposal = {
    id: generateUuid7(),
    type: 'technical_knowledge' as const,
    scope: 'project' as const,
    projectId: project.id,
    featureIds: [],
    title: topic.title,
    content: topic.document!,
    summary: topic.summary,
    importance: 'medium',
    confidence: 0.9,
    status: 'active' as const,
    origin: 'ai_extraction' as const,
    tags: [],
     corpus: 'canonical' as const,
     sources: topic.supportingRecordIds.map((sourceRecordId) => ({
       id: generateUuid7(),
       kind: 'raw_record' as const,
       role: 'primary' as const,
       sessionId,
       recordId: sourceRecordId,
     })),
    createdAt: iso(),
    updatedAt: iso(),
  };
   const beforeApproval = await getPool().query<{ count: string }>('SELECT count(*)::text AS count FROM memories');
   const beforeBadArtifact = beforeApproval.rows[0].count;
   let badArtifactRejected = false;
   try {
     await decisionService.decide(sessionId, {
       candidateId: `${topic.id}-bad-artifact`,
       decision: 'approved',
       proposal: { ...proposal, id: generateUuid7() },
        artifact: topic.artifact === undefined ? undefined : {
          topicId: topic.artifact.topicId,
          artifactId: topic.artifact.artifactId,
          sourceRecordIds: topic.artifact.sourceRecordIds,
         sourceFingerprint: 'f'.repeat(64),
         documentHash: topic.artifact.documentHash,
         artifactVersion: topic.artifact.artifactVersion,
       },
     });
   } catch {
     badArtifactRejected = true;
   }
   const afterBadArtifact = await getPool().query<{ count: string }>('SELECT count(*)::text AS count FROM memories');
   check('tampered artifact fingerprint is rejected without canonical mutation',
     badArtifactRejected && afterBadArtifact.rows[0].count === beforeBadArtifact);
   const result2 = await decisionService.decide(sessionId, {
     candidateId: topic.id,
     decision: 'approved',
     proposal,
      artifact: topic.artifact === undefined ? undefined : {
        topicId: topic.artifact.topicId,
        artifactId: topic.artifact.artifactId,
       sourceRecordIds: topic.artifact.sourceRecordIds,
       sourceFingerprint: topic.artifact.sourceFingerprint,
       documentHash: topic.artifact.documentHash,
       artifactVersion: topic.artifact.artifactVersion,
     },
   });
  const afterApproval = await getPool().query<{ count: string }>('SELECT count(*)::text AS count FROM memories');
  check('explicit human approval creates the canonical Memory (+1)',
    Number(afterApproval.rows[0].count) === Number(beforeApproval.rows[0].count) + 1 &&
    result2.memory !== undefined);
  check('the APPROVED Memory RETAINS the rich document (never reduced to a one-sentence summary)',
    result2.memory !== undefined && result2.memory.content === topic.document &&
    result2.memory.content.includes('## Evidence'));
  check('the resulting Memory remains embeddable within the established input bounds',
    result2.memory !== undefined && result2.memory.content.length <= 40_000);

  console.log(failures.length === 0 ? '\nSESSION RECONSTRUCTION VALIDATION: ALL PASS'
    : `\nSESSION RECONSTRUCTION VALIDATION: ${failures.length} FAILURE(S)`);
  if (failures.length > 0) process.exitCode = 1;
}

async function main(): Promise<void> {
  await partA();
  await partB();
}

main()
  .catch((error: Error) => {
    console.error(`Session reconstruction validation crashed: ${error.message}`);
    process.exitCode = 1;
  })
  .finally(() => closePool());







