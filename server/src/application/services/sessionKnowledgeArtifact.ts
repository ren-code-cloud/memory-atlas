import { createHash } from 'node:crypto';
import type { Session } from '../../../../src/domain';
import type {
  SessionClaim,
  SessionDecision,
  SessionEvidenceRef,
  SessionKnowledgeArtifact,
  SessionKnowledgeStructure,
  SessionProblem,
  SessionSynthesisCoverage,
  SessionSynthesisTopicInput,
  SessionTopicReference,
} from '../ports';
export const SESSION_KNOWLEDGE_SCHEMA_VERSION = 'session-knowledge-v2' as const;
export const SESSION_SYNTHESIS_MAX_TOPICS = 50;
export const SESSION_SYNTHESIS_MAX_INPUT_CHARS = 200_000;
export const SESSION_SYNTHESIS_MAX_MARKDOWN_CHARS = 120_000;
export const SESSION_KNOWLEDGE_ARTIFACT_VERSION = 2;

export interface SessionArtifactInput {
  session: Session;
  structure: SessionKnowledgeStructure;
  coverage: SessionSynthesisCoverage;
  provider: string;
  model?: string;
  promptVersion: string;
  createdAt?: string;
}

export function buildSessionKnowledgeArtifact(input: SessionArtifactInput): SessionKnowledgeArtifact {
  const markdown = renderSessionMarkdown(input.structure, input.session.title, input.coverage);
  if (markdown.length > SESSION_SYNTHESIS_MAX_MARKDOWN_CHARS) {
    throw new Error(`Session document exceeds ${SESSION_SYNTHESIS_MAX_MARKDOWN_CHARS} characters`);
  }
  const sourceFingerprint = fingerprintSessionSources(input.structure.topics);
  const documentHash = sha256(markdown);
  // Session identity is derived from the contributing Phase 11 knowledge
  // hashes, so changing any topic's knowledge changes this artifact's identity.
  const knowledgeFingerprint = fingerprintSessionKnowledge(input.structure.topics);
  const artifactId = sha256(
    `session-artifact\n${SESSION_KNOWLEDGE_SCHEMA_VERSION}\n${input.session.id}\n` +
    `${sourceFingerprint}\n${knowledgeFingerprint}\n${documentHash}`,
  );
  const createdAt = input.createdAt ?? new Date().toISOString();
  const sortedTopics = [...input.structure.topics].sort((left, right) => left.topicId.localeCompare(right.topicId));
  const incomplete = input.coverage.missingCount > 0 || input.coverage.omittedCount > 0;
  return {
    artifactId,
    sessionId: input.session.id,
    title: input.session.title,
    structure: input.structure,
    markdown,
    status: incomplete ? 'partial' : 'available',
    coverage: input.coverage,
    provenance: {
      sessionId: input.session.id,
      contributingTopicIds: sortedTopics.map((topic) => topic.topicId),
      contributingArtifactIds: sortedTopics.map((topic) => topic.artifactId),
      sourceRecordIds: uniqueSorted(sortedTopics.flatMap((topic) => topic.sourceRecordIds)),
      topicArtifactVersions: sortedTopics.map((topic) => ({
        topicId: topic.topicId,
        artifactId: topic.artifactId,
        artifactVersion: topic.artifactVersion,
        sourceFingerprint: topic.sourceFingerprint,
        documentHash: topic.documentHash,
        knowledgeHash: topic.knowledgeHash,
      })),
      sourceFingerprint,
      documentHash,
    },
    artifactVersion: SESSION_KNOWLEDGE_ARTIFACT_VERSION,
    generator: {
      provider: input.provider,
      ...(input.model !== undefined ? { model: input.model } : {}),
      promptVersion: input.promptVersion,
    },
    createdAt,
    updatedAt: createdAt,
  };
}

export function fingerprintSessionSources(topics: SessionTopicReference[]): string {
  return sha256(JSON.stringify([...topics]
    .sort((left, right) => left.topicId.localeCompare(right.topicId))
    .map((topic) => ({
      topicId: topic.topicId,
      artifactId: topic.artifactId,
      artifactVersion: topic.artifactVersion,
      sourceFingerprint: topic.sourceFingerprint,
      documentHash: topic.documentHash,
      sourceRecordIds: [...topic.sourceRecordIds].sort(),
    }))));
}

/**
 * Fingerprint of the contributing Phase 11 KNOWLEDGE identity. Kept separate
 * from the source fingerprint so a reviewer can tell "the evidence moved" from
 * "the synthesis of that evidence moved".
 */
export function fingerprintSessionKnowledge(topics: SessionTopicReference[]): string {
  return sha256(JSON.stringify([...topics]
    .sort((left, right) => left.topicId.localeCompare(right.topicId))
    .map((topic) => ({
      topicId: topic.topicId,
      artifactId: topic.artifactId,
      artifactVersion: topic.artifactVersion,
      knowledgeHash: topic.knowledgeHash,
    }))));
}

/**
 * Application-owned session rendering. Sections with no meaningful content are
 * OMITTED rather than filled with placeholder prose — a reviewer must be able
 * to trust that an absent section means "not established", not "nothing to say".
 */
export function renderSessionMarkdown(
  structure: SessionKnowledgeStructure,
  title: string,
  coverage?: SessionSynthesisCoverage,
): string {
  const lines: string[] = [`# ${title}`, '', '## Executive Summary', '', structure.executiveSummary, ''];

  lines.push(
    '## Business Intent',
    '',
    `**Category:** ${structure.sessionIntent.category} **(${structure.sessionIntent.epistemicStatus})**`,
    '',
    structure.sessionIntent.statement,
    '',
  );

  const contextEntries = Object.entries(structure.context).filter(
    (entry): entry is [string, string] => typeof entry[1] === 'string' && entry[1].trim().length > 0,
  );
  if (contextEntries.length > 0) {
    lines.push('## Session Context', '');
    for (const [key, value] of contextEntries) lines.push(`- **${labelFor(key)}:** ${value}`);
    lines.push('');
  }

  if (coverage !== undefined && (coverage.missingCount > 0 || coverage.omittedCount > 0)) {
    lines.push('## Synthesis Coverage', '');
    lines.push(`- Validated topics discovered: ${coverage.topicCount}`);
    lines.push(`- Topic artifacts included: ${coverage.includedCount} of ${coverage.artifactCount}`);
    if (coverage.missingCount > 0) {
      lines.push(`- Topics without a reconstructable artifact: ${coverage.missingCount}`);
    }
    if (coverage.omittedCount > 0) {
      lines.push(`- Topics omitted by the synthesis input budget: ${coverage.omittedCount}`);
    }
    if (coverage.reason !== undefined) lines.push(`- Reason: \`${coverage.reason}\``);
    lines.push('', '> This synthesis does not claim full coverage of the session.', '');
  }

  lines.push('## Topics', '');
  for (const [index, topic] of structure.topics.entries()) {
    lines.push(
      `### ${index + 1} — ${topic.title}`,
      '',
      topic.summary,
      '',
      `- Topic ID: \`${topic.topicId}\``,
      `- Artifact: \`${topic.artifactId}\` (v${topic.artifactVersion})`,
      `- Knowledge hash: \`${topic.knowledgeHash}\``,
      '',
    );
  }

  if (structure.topicRelationships.length > 0) {
    lines.push('## How the Topics Relate', '');
    for (const relationship of structure.topicRelationships) {
      lines.push(
        `- **${relationship.fromTopicId} → ${relationship.toTopicId}: ${relationship.type}** ` +
        `(${relationship.epistemicStatus}) — ${relationship.statement}${evidenceText(relationship.evidence)}`,
      );
    }
    lines.push('');
  }

  appendClaimSection(lines, 'Major Findings', structure.majorFindings);
  appendClaimSection(lines, 'Business Rules', structure.businessRules);
  appendDecisionSection(lines, structure.decisions);
  appendProblemSection(lines, structure.problems);
  appendOutcomeSection(lines, structure.outcomes);
  appendClaimSection(lines, 'Dependencies', structure.dependencies);
  appendClaimSection(lines, 'Constraints', structure.constraints);
  appendContradictionSection(lines, structure.contradictions);
  appendClaimSection(lines, 'Validation Evidence', structure.validationEvidence);
  appendClaimSection(lines, 'Reusable Knowledge', structure.reusableKnowledge);
  appendClaimSection(lines, 'Unresolved Questions', structure.openQuestions);

  lines.push(
    '## Provenance',
    '',
    `- Contributing topic artifacts: ${structure.topics.length}`,
    `- Distinct source records: ${uniqueSorted(structure.topics.flatMap((topic) => topic.sourceRecordIds)).length}`,
    '',
  );
  return lines.join('\n');
}

export function toSessionSynthesisTopicInputs(
  topics: Array<{ candidateId: string; artifact: SessionSynthesisTopicInput }>,
): SessionSynthesisTopicInput[] {
  return topics.map(({ candidateId, artifact }) => ({ ...artifact, candidateId }));
}

/** Emits a section only when it carries real content. No placeholder prose. */
function appendClaimSection(
  lines: string[],
  heading: string,
  claims: Array<Pick<SessionClaim, 'statement' | 'epistemicStatus' | 'evidence'>>,
): void {
  if (claims.length === 0) return;
  lines.push(`## ${heading}`, '');
  for (const claim of claims) {
    lines.push(`- ${claim.statement} **(${claim.epistemicStatus})**${evidenceText(claim.evidence)}`);
  }
  lines.push('');
}

function appendDecisionSection(lines: string[], decisions: SessionDecision[]): void {
  if (decisions.length === 0) return;
  lines.push('## Decisions', '');
  for (const decision of decisions) {
    lines.push(`- ${decision.statement} **(${decision.epistemicStatus})**${evidenceText(decision.evidence)}`);
    if (decision.context) lines.push(`  - Context: ${decision.context}`);
    if (decision.reason) lines.push(`  - Reason: ${decision.reason}`);
    if (decision.alternatives.length > 0) lines.push(`  - Alternatives: ${decision.alternatives.join(' · ')}`);
    if (decision.unresolvedConsequences.length > 0) lines.push(`  - Unresolved consequences: ${decision.unresolvedConsequences.join(' · ')}`);
  }
  lines.push('');
}

function appendProblemSection(lines: string[], problems: SessionProblem[]): void {
  if (problems.length === 0) return;
  lines.push('## Problems and Root Causes', '');
  for (const problem of problems) {
    lines.push(`- ${problem.statement} **(${problem.status})**${evidenceText(problem.evidence)}`);
    if (problem.observedBehavior) lines.push(`  - Observed behavior: ${problem.observedBehavior}`);
    if (problem.rootCause) lines.push(`  - Root cause: ${problem.rootCause.statement} (${problem.rootCause.epistemicStatus})`);
    if (problem.impact) lines.push(`  - Impact: ${problem.impact}`);
    if (problem.resolution) lines.push(`  - Resolution: ${problem.resolution}`);
  }
  lines.push('');
}

function appendOutcomeSection(
  lines: string[],
  outcomes: Array<{ statement: string; status: string; epistemicStatus: string; evidence: SessionEvidenceRef[] }>,
): void {
  if (outcomes.length === 0) return;
  lines.push('## Session Outcome', '');
  for (const outcome of outcomes) {
    lines.push(`- ${outcome.statement} **(${outcome.status}/${outcome.epistemicStatus})**${evidenceText(outcome.evidence)}`);
  }
  lines.push('');
}

function appendContradictionSection(lines: string[], contradictions: SessionKnowledgeStructure['contradictions']): void {
  if (contradictions.length === 0) return;
  lines.push('## Contradictions and Unresolved Claims', '');
  for (const contradiction of contradictions) {
    lines.push(`- **${contradiction.status.toUpperCase()}**${evidenceText([{ topicIds: contradiction.affectedTopicIds, sourceRecordIds: contradiction.sourceRecordIds }])}`);
    for (const statement of contradiction.statements) lines.push(`  - ${statement.statement}`);
    if (contradiction.resolution) lines.push(`  - Resolution: ${contradiction.resolution}`);
  }
  lines.push('');
}

function evidenceText(evidence: SessionEvidenceRef[]): string {
  const topicIds = uniqueSorted(evidence.flatMap((entry) => entry.topicIds));
  const recordIds = uniqueSorted(evidence.flatMap((entry) => entry.sourceRecordIds));
  const parts: string[] = [];
  if (topicIds.length > 0) parts.push(`topics: ${topicIds.join(', ')}`);
  if (recordIds.length > 0) parts.push(`records: ${recordIds.join(', ')}`);
  return parts.length === 0 ? '' : ` (evidence: ${parts.join('; ')})`;
}

function labelFor(key: string): string {
  return key.replace(/([A-Z])/g, ' $1').replace(/^./, (value) => value.toUpperCase());
}

function uniqueSorted(values: string[]): string[] {
  return [...new Set(values)].sort();
}

function sha256(value: string): string {
  return createHash('sha256').update(value, 'utf8').digest('hex');
}
