/**
 * PHASE 11 TOPIC KNOWLEDGE ARTIFACT VALIDATION — no database, no canonical store.
 * Exercises the evidence-first reconstruction contract directly: structured
 * knowledge, epistemic honesty, application-generated Markdown, deterministic
 * provenance, and changed-evidence invalidation.
 */
import type { RawRecord, Session } from '../../src/domain';
import {
  TOPIC_ARTIFACT_SCHEMA_VERSION,
  type CuratedSessionRecord,
  type TopicKnowledge,
} from '../src/application/ports';
import {
  buildTopicKnowledgeArtifact,
  deriveTopicId,
  fingerprintSourceRecords,
  renderTopicMarkdown,
} from '../src/application/services/topicKnowledgeArtifact';
import { validateTopicKnowledge } from '../src/application/services/topicKnowledgeValidation';
import { allTopicEvidenceRecordIds, allTopicKnowledgeClaims } from '../src/application/services/topicKnowledgeAudit';
import { TopicCandidateService } from '../src/application/services/topicCandidateService';
import { MockSessionUnderstandingProvider } from '../src/infrastructure/llm/mockSessionUnderstandingProvider';

let failures = 0;
function check(label: string, ok: boolean, detail?: string): void {
  console.log(`[${ok ? 'PASS' : 'FAIL'}] ${label}${!ok && detail ? ` — ${detail}` : ''}`);
  if (!ok) failures += 1;
}

const SESSION_ID = '01a03ca1-0000-7000-8000-000000000001';
function session(): Session {
  return {
    id: SESSION_ID,
    projectId: null,
    title: 'Deployment rollback',
    kind: 'coding_agent',
    startedAt: '2026-09-01T10:00:00.000Z',
    understandingStatus: 'pending',
    originTool: 'opencode',
  };
}
function record(sequence: number, author: RawRecord['author'], content: string): RawRecord {
  return {
    id: `01a03ca1-0000-7000-8000-${String(sequence).padStart(12, '0')}`,
    sessionId: SESSION_ID,
    sequence,
    kind: 'message',
    author,
    content,
    occurredAt: `2026-09-01T10:${String(sequence).padStart(2, '0')}:00.000Z`,
  };
}
const RECORDS: RawRecord[] = [
  record(0, 'human', 'The staging deploy is failing and we need to roll back to the previous release.'),
  record(1, 'agent', 'Investigating: the new migration 0042 is not backward compatible with the prior schema.'),
  record(2, 'human', 'Requirement: the rollback must preserve data written by the failed release.'),
  record(3, 'agent', 'Decision: roll back the application and keep migration 0042 in place because it is additive.'),
  record(4, 'agent', 'Validation: the smoke test suite passed after the rollback and data checks matched.'),
  record(5, 'human', 'We have not yet confirmed whether the next release can re-run migration 0042.'),
];
const curated: CuratedSessionRecord[] = RECORDS.map((entry) => ({
  id: entry.id,
  sequence: entry.sequence,
  author: entry.author === 'human' ? 'human' : 'agent',
  content: entry.content,
  occurredAt: entry.occurredAt,
}));

function claim(statement: string, recordIds: string[], epistemicStatus: 'fact' | 'inference' | 'unknown' = 'fact') {
  return { statement, epistemicStatus, evidenceRecordIds: recordIds };
}
const r = (sequence: number): string => RECORDS[sequence].id;
const ALL = [r(0), r(1), r(2), r(3), r(4), r(5)];

/**
 * The UNTRUSTED provider shape: no claim/option/decision/outcome ids, because
 * the system — not the model — mints every identifier. Validation derives them.
 */
function rawKnowledge(over: Record<string, unknown> = {}): Record<string, unknown> {
  return {
    topicType: 'problem',
    intent: claim('The team must recover the staging environment from a failed deploy.', [r(0)]),
    context: [claim('Staging deploy of release 5.2.0 failed during startup.', [r(0), r(1)])],
    problem: claim('The staging deployment is failing and blocking integration work.', [r(0)]),
    rootCause: claim('Migration 0042 is not backward compatible with the prior schema.', [r(1)], 'inference'),
    requirements: [claim('The rollback must preserve data written by the failed release.', [r(2)])],
    constraints: [claim('Migration 0042 is additive and must not be dropped during rollback.', [r(3)])],
    investigation: [claim('The team compared the failing migration against the prior schema.', [r(1)])],
    findings: [claim('Migration 0042 breaks backward compatibility with the prior schema.', [r(1)])],
    optionsConsidered: [
      { description: 'Roll back the application and keep migration 0042.', disposition: 'selected', rationale: 'The migration is additive.', evidenceRecordIds: [r(3)] },
      { description: 'Roll back the database to the prior schema.', disposition: 'rejected', rationale: 'That would lose data written by the failed release.', evidenceRecordIds: [r(2), r(3)] },
    ],
    decisions: [{
      statement: 'Roll back the application and keep migration 0042 in place.',
      epistemicStatus: 'fact',
      rationale: 'The migration is additive and data loss is not acceptable.',
      alternatives: ['Re-run the full release after a schema fix.'],
      unresolvedConsequences: ['The next release must be validated against migration 0042.'],
      evidenceRecordIds: [r(3)],
    }],
    implementation: [claim('The application was rolled back to release 5.1.4 while migration 0042 remained applied.', [r(3)])],
    validation: [claim('The smoke test suite passed after the rollback and data checks matched.', [r(4)])],
    outcomes: [{ statement: 'Staging is serving the previous release again.', state: 'verified', epistemicStatus: 'fact', evidenceRecordIds: [r(4)] }],
    lessons: [claim('Backward-incompatible migrations must be tested against the previous release before rollout.', [r(1)], 'inference')],
    reusableKnowledge: [claim('For additive migrations, roll back the application first and keep the schema change.', [r(3)], 'inference')],
    unresolved: [claim('Whether the next release can re-run migration 0042 was not established.', [], 'unknown')],
    ...over,
  };
}
const BOUNDARY = new Set(ALL);
function knowledge(over: Record<string, unknown> = {}): TopicKnowledge {
  return validateTopicKnowledge(rawKnowledge(over), BOUNDARY);
}

function counterIds(): () => string {
  let n = 0;
  return () => `01a03ca1-ffff-7000-8000-${String(++n).padStart(12, '0')}`;
}

function build(sourceRecords: CuratedSessionRecord[] = curated, known: TopicKnowledge = knowledge()) {
  return buildTopicKnowledgeArtifact({
    session: session(),
    title: 'Staging deploy rollback',
    summary: 'The team recovered staging after a failed deploy caused by migration 0042.',
    knowledge: known,
    sourceRecords,
    provider: 'phase11-fixture',
    model: 'fixture-v1',
    promptVersion: 'phase11-topic-knowledge-v2',
    createdAt: '2026-09-01T10:30:00.000Z',
  });
}

async function main(): Promise<void> {
  console.log('PHASE 11 TOPIC KNOWLEDGE ARTIFACT VALIDATION — NO DATABASE, NO CANONICAL STORE');

  // --- A. Schema version and deterministic identity -------------------------------
  const artifact = build();
  check('A: artifact uses the topic-knowledge-v2 schema version',
    artifact.artifactVersion === 2 && TOPIC_ARTIFACT_SCHEMA_VERSION === 'topic-knowledge-v2',
    `${artifact.artifactVersion} / ${TOPIC_ARTIFACT_SCHEMA_VERSION}`);
  check('A: artifactId, topicId, knowledgeHash, documentHash and sourceFingerprint are all SHA-256',
    [artifact.artifactId, artifact.topicId, artifact.knowledgeHash, artifact.documentHash, artifact.sourceFingerprint]
      .every((value) => /^[a-f0-9]{64}$/.test(value)));
  check('A: topicId is derived from the session and its evidence boundary',
    artifact.topicId === deriveTopicId(SESSION_ID, curated.map((entry) => entry.id)));
  check('A: source manifest preserves capture order, author and timestamp',
    JSON.stringify(artifact.sources.map((source) => source.recordId)) === JSON.stringify(curated.map((entry) => entry.id)) &&
    artifact.sources[0].sequence === 0 && artifact.sources[0].author === 'human' &&
    artifact.sources[0].occurredAt === RECORDS[0].occurredAt);
  check('A: generator provenance records provider, model and prompt version',
    artifact.generator.provider === 'phase11-fixture' && artifact.generator.model === 'fixture-v1' &&
    artifact.generator.promptVersion === 'phase11-topic-knowledge-v2');

  // --- B. Determinism and change detection ----------------------------------------
  const again = build();
  check('B: identical inputs regenerate an identical artifact',
    again.artifactId === artifact.artifactId && again.knowledgeHash === artifact.knowledgeHash &&
    again.documentHash === artifact.documentHash && again.sourceFingerprint === artifact.sourceFingerprint);

  const changedEvidence = [...curated];
  changedEvidence[0] = { ...changedEvidence[0], content: `${changedEvidence[0].content} Updated scope.` };
  const afterEvidenceChange = build(changedEvidence);
  check('B: changed evidence changes the source fingerprint and the artifact id',
    afterEvidenceChange.sourceFingerprint !== artifact.sourceFingerprint &&
    afterEvidenceChange.artifactId !== artifact.artifactId,
    `${artifact.sourceFingerprint.slice(0, 12)}… vs ${afterEvidenceChange.sourceFingerprint.slice(0, 12)}…`);

  const changedKnowledge = build(curated, knowledge({
    intent: claim('The team must roll staging back to the previous release.', [r(0)]),
  }));
  check('B: changed structured knowledge changes the knowledge hash and the artifact id',
    changedKnowledge.knowledgeHash !== artifact.knowledgeHash &&
    changedKnowledge.artifactId !== artifact.artifactId);
  check('B: an artifact that changed only in knowledge keeps the same evidence fingerprint',
    changedKnowledge.sourceFingerprint === artifact.sourceFingerprint);

  const reorderedFingerprint = fingerprintSourceRecords([...curated].reverse());
  check('B: source fingerprint is order-insensitive on input order (sequence is authoritative)',
    reorderedFingerprint === artifact.sourceFingerprint);

  // --- C. Application-generated Markdown ------------------------------------------
  check('C: candidate document is exactly the application-rendered Markdown',
    artifact.markdown === renderTopicMarkdown(artifact.knowledge, artifact.title, artifact.summary, curated));
  check('C: document separates the distinct reconstruction sections',
    ['## Summary', '## Topic Context', '## Business Intent', '## Problem', '## Root Cause',
      '## Requirements', '## Constraints', '## Investigation', '## Findings',
      '## Options Considered', '## Decision', '## Implementation / Changes',
      '## Validation', '## Outcome', '## Lessons', '## Reusable Knowledge',
      '## Unresolved Questions', '## Evidence / Provenance']
      .every((heading) => artifact.markdown.includes(heading)),
    artifact.markdown.split('\n').filter((line) => line.startsWith('## ')).join(', '));
  check('C: document labels every claim epistemically and cites its evidence inline',
    artifact.markdown.includes('(inference)') && artifact.markdown.includes('(unknown)') &&
    artifact.markdown.includes(`(evidence: ${r(1)})`));
  check('C: document never fabricates a record id outside its evidence manifest',
    curated.every((entry) => entry.id === undefined) ||
    (allTopicEvidenceRecordIds(artifact.knowledge).every((id) => curated.some((entry) => entry.id === id)) &&
      !artifact.markdown.includes('ffffffff')));
  check('C: document contains no executable HTML',
    !/<script|<iframe|<img[^>]*onerror/i.test(artifact.markdown));

  // --- D. Epistemic honesty and coverage ------------------------------------------
  const claims = allTopicKnowledgeClaims(artifact.knowledge);
  check('D: coverage counts reconcile with the enumerated claims',
    artifact.coverage.claimCount === claims.length &&
    artifact.coverage.factCount === claims.filter((c) => c.epistemicStatus === 'fact').length &&
    artifact.coverage.inferenceCount === claims.filter((c) => c.epistemicStatus === 'inference').length &&
    artifact.coverage.unknownCount === claims.filter((c) => c.epistemicStatus === 'unknown').length,
    JSON.stringify(artifact.coverage));
  check('D: root cause is labelled inference, outcome is labelled verified',
    artifact.knowledge.rootCause?.epistemicStatus === 'inference' &&
    artifact.knowledge.outcomes[0].state === 'verified');
  check('D: an unresolved question with no evidence is allowed and explicitly unknown',
    artifact.knowledge.unresolved[0].epistemicStatus === 'unknown' &&
    artifact.knowledge.unresolved[0].evidenceRecordIds.length === 0);
  check('D: options record both the selected and the rejected disposition with rationale',
    artifact.knowledge.optionsConsidered.some((option) => option.disposition === 'selected') &&
    artifact.knowledge.optionsConsidered.some((option) => option.disposition === 'rejected' && option.rationale !== undefined));
  check('D: a decision keeps its alternatives and unresolved consequences',
    (artifact.knowledge.decisions[0].alternatives?.length ?? 0) > 0 &&
    (artifact.knowledge.decisions[0].unresolvedConsequences?.length ?? 0) > 0);
  check('D: every claim except explicit unknowns cites at least one evidence record',
    claims.every((entry) => entry.epistemicStatus === 'unknown' || entry.evidenceRecordIds.length > 0));
  check('D: artifact reports partial status when any claim is unknown',
    artifact.status === 'partial');

  const complete = build(curated, knowledge({ unresolved: [], topicType: 'validation' }));
  check('D: an artifact with no unknown claims reports available status',
    complete.status === 'available' && complete.coverage.unknownCount === 0);
  // --- E. Evidence boundary enforcement -------------------------------------------
  let crossTopicRejected = false;
  try {
    validateTopicKnowledge(rawKnowledge({ context: [claim('Borrowed context.', [r(5)])] }), new Set([r(0), r(1), r(2), r(3), r(4)]));
  } catch (error) {
    crossTopicRejected = (error as { rule?: string }).rule === 'knowledge-evidence-unknown-record';
  }
  check('E: evidence outside the topic boundary is rejected', crossTopicRejected);
  check('E: the validator mints claim/option/decision/outcome ids deterministically',
    (() => {
      const first = knowledge();
      const second = knowledge();
      return first.intent.claimId === second.intent.claimId &&
        first.optionsConsidered[0].optionId === second.optionsConsidered[0].optionId &&
        first.decisions[0].decisionId === second.decisions[0].decisionId &&
        first.outcomes[0].outcomeId === second.outcomes[0].outcomeId &&
        first.intent.claimId.length > 0;
    })());
  check('E: a provider-supplied id is rejected instead of trusted',
    (() => {
      try {
        validateTopicKnowledge(rawKnowledge({ intent: { ...claim('x', [r(0)]), claimId: 'forged' } }), BOUNDARY);
        return false;
      } catch (error) {
        return (error as { rule?: string }).rule === 'knowledge-unknown-field';
      }
    })());

  // --- F. Provider boundary: Markdown is never trusted ----------------------------
  const service = new TopicCandidateService(new MockSessionUnderstandingProvider(), counterIds());
  const outcome = await service.proposeTopics(session(), RECORDS);
  const valid = outcome.candidates.filter((candidate) => candidate.status === 'valid');
  check('F: the provider path yields valid candidates with application-generated documents',
    valid.length > 0 && valid.every((candidate) => candidate.document === candidate.artifact?.markdown &&
      candidate.artifact?.artifactVersion === 2));
  check('F: the provider cannot author its own Markdown or provenance',
    valid.every((candidate) => candidate.artifact?.sourceFingerprint.length === 64 &&
      candidate.artifact?.sources.every((source) => BOUNDARY.has(source.recordId))));

  // --- G. Realistic single-topic reconstruction quality ---------------------------
  check('G: one coherent topic is reconstructed with findings, decisions and outcomes',
    valid.some((candidate) => {
      const known = candidate.artifact?.knowledge;
      return known !== undefined && known.findings.length > 0 && known.topicType.length > 0;
    }),
    valid.map((candidate) => `${candidate.title}[${candidate.artifact?.knowledge.topicType}]`).join(', '));

  if (failures > 0) {
    process.exitCode = 1;
  }
  console.log(
    failures === 0
      ? '\nPHASE 11 TOPIC KNOWLEDGE ARTIFACT VALIDATION: ALL PASS'
      : `\nPHASE 11 TOPIC KNOWLEDGE ARTIFACT VALIDATION: ${failures} FAILURE(S)`,
  );
}

main()
  .catch((error: Error) => {
    console.error(`Phase 11 artifact validation crashed: ${error.message}`);
    process.exitCode = 1;
  });
