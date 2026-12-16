import { createHash } from 'node:crypto';
import type { Session } from '../../../../src/domain';
import type {
  CuratedSessionRecord,
  TopicKnowledge,
  TopicKnowledgeArtifact,
  TopicKnowledgeClaim,
} from '../ports';
import { TOPIC_ARTIFACT_SCHEMA_VERSION } from '../ports';
import {
  allTopicEvidenceRecordIds,
  allTopicKnowledgeClaims,
} from './topicKnowledgeAudit';

export const TOPIC_DOCUMENT_MAX_CHARS = 40_000;
export const TOPIC_TITLE_MAX_CHARS = 300;
export const TOPIC_SUMMARY_MAX_CHARS = 4_000;
export const TOPIC_WHY_MAX_CHARS = 2_000;
export const SESSION_UNDERSTANDING_MAX_TOPICS = 50;

export interface TopicArtifactInput {
  session: Session;
  title: string;
  summary: string;
  knowledge: TopicKnowledge;
  sourceRecords: CuratedSessionRecord[];
  provider: string;
  model?: string;
  promptVersion: string;
  createdAt?: string;
}

export function deriveTopicId(sessionId: string, sourceRecordIds: string[]): string {
  return sha256(`topic\n${sessionId}\n${[...sourceRecordIds].join('\n')}`);
}

export function buildTopicKnowledgeArtifact(input: TopicArtifactInput): TopicKnowledgeArtifact {
  if (input.sourceRecords.length === 0) throw new Error('A topic artifact requires source records');
  const sourceRecords = [...input.sourceRecords].sort((left, right) => left.sequence - right.sequence);
  const sourceRecordIds = sourceRecords.map((record) => record.id);
  const available = new Set(sourceRecordIds);
  for (const recordId of allEvidenceRecordIds(input.knowledge)) {
    if (!available.has(recordId)) throw new Error(`Topic knowledge cites unavailable evidence: ${recordId}`);
  }
  const markdown = renderTopicMarkdown(
    input.knowledge,
    input.title,
    input.summary,
    sourceRecords,
  );
  if (markdown.length > TOPIC_DOCUMENT_MAX_CHARS) {
    throw new Error(`Topic document exceeds ${TOPIC_DOCUMENT_MAX_CHARS} characters`);
  }
  const sourceFingerprint = fingerprintSourceRecords(sourceRecords);
  const knowledgeHash = sha256(JSON.stringify(input.knowledge));
  const documentHash = sha256(markdown);
  const topicId = deriveTopicId(input.session.id, sourceRecordIds);
  const generatorIdentity = `${input.provider}\n${input.model ?? ''}\n${input.promptVersion}`;
  const artifactId = sha256([
    'artifact',
    TOPIC_ARTIFACT_SCHEMA_VERSION,
    input.session.id,
    topicId,
    sourceFingerprint,
    knowledgeHash,
    documentHash,
    input.title,
    input.summary,
    generatorIdentity,
  ].join('\n'));
  const coverage = knowledgeCoverage(input.knowledge, sourceRecordIds.length);
  const createdAt = input.createdAt ?? new Date().toISOString();
  return {
    artifactId,
    topicId,
    sessionId: input.session.id,
    title: input.title,
    summary: input.summary,
    knowledge: input.knowledge,
    markdown,
    knowledgeHash,
    documentHash,
    sourceFingerprint,
    sourceRecordIds,
    sources: sourceRecords.map((record) => ({
      recordId: record.id,
      sequence: record.sequence,
      author: record.author,
      occurredAt: record.occurredAt,
    })),
    coverage,
    artifactVersion: 2,
    generator: {
      provider: input.provider,
      ...(input.model !== undefined ? { model: input.model } : {}),
      promptVersion: input.promptVersion,
    },
    createdAt,
    status: input.knowledge.intent.epistemicStatus === 'unknown' || coverage.unknownCount > 0
      ? 'partial'
      : 'available',
  };
}

export function fingerprintSourceRecords(
  sourceRecords: Array<Pick<CuratedSessionRecord, 'id' | 'sequence' | 'author' | 'occurredAt' | 'content'>>,
): string {
  return sha256(JSON.stringify([...sourceRecords]
    .sort((left, right) => left.sequence - right.sequence)
    .map((record) => ({
      id: record.id,
      sequence: record.sequence,
      author: record.author,
      occurredAt: record.occurredAt,
      content: record.content,
    }))));
}

export function renderTopicMarkdown(
  knowledge: TopicKnowledge,
  title: string,
  summary: string,
  sources: CuratedSessionRecord[],
): string {
  const lines: string[] = [`# ${title}`, '', '## Summary', '', summary, ''];
  lines.push(`**Topic type:** ${knowledge.topicType}`, '');
  appendClaim(lines, 'Topic Context', knowledge.context);
  appendClaim(lines, 'Business Intent', [knowledge.intent]);
  appendClaim(lines, 'Problem', knowledge.problem === undefined ? [] : [knowledge.problem]);
  appendClaim(lines, 'Root Cause', knowledge.rootCause === undefined ? [] : [knowledge.rootCause]);
  appendClaim(lines, 'Requirements', knowledge.requirements);
  appendClaim(lines, 'Constraints', knowledge.constraints);
  appendClaim(lines, 'Investigation', knowledge.investigation);
  appendClaim(lines, 'Findings', knowledge.findings);

  if (knowledge.optionsConsidered.length > 0) {
    lines.push('## Options Considered', '');
    for (const option of knowledge.optionsConsidered) {
      lines.push(`- **${option.disposition}** — ${option.description}${option.rationale ? ` Rationale: ${option.rationale}` : ''}${evidenceSuffix(option.evidenceRecordIds)}`);
    }
    lines.push('');
  }
  if (knowledge.decisions.length > 0) {
    lines.push('## Decision', '');
    for (const decision of knowledge.decisions) {
      lines.push(`- ${decision.statement} **(${decision.epistemicStatus})**${decision.rationale ? ` Rationale: ${decision.rationale}` : ''}${evidenceSuffix(decision.evidenceRecordIds)}`);
      if (decision.alternatives?.length) lines.push(`  - Alternatives considered: ${decision.alternatives.join(' · ')}`);
      if (decision.unresolvedConsequences?.length) lines.push(`  - Unresolved consequences: ${decision.unresolvedConsequences.join(' · ')}`);
    }
    lines.push('');
  }

  appendClaim(lines, 'Implementation / Changes', knowledge.implementation);
  appendClaim(lines, 'Validation', knowledge.validation);
  if (knowledge.outcomes.length > 0) {
    lines.push('## Outcome', '');
    for (const outcome of knowledge.outcomes) {
      lines.push(`- **${outcome.state}** — ${outcome.statement} (${outcome.epistemicStatus})${evidenceSuffix(outcome.evidenceRecordIds)}`);
    }
    lines.push('');
  }
  appendClaim(lines, 'Lessons', knowledge.lessons);
  appendClaim(lines, 'Reusable Knowledge', knowledge.reusableKnowledge);
  appendClaim(lines, 'Unresolved Questions', knowledge.unresolved);

  lines.push('## Evidence / Provenance', '');
  for (const source of [...sources].sort((left, right) => left.sequence - right.sequence)) {
    lines.push(`- **#${source.sequence} ${source.author}** · ${source.occurredAt} · \`${source.id}\``);
  }
  lines.push('');
  return lines.join('\n');
}

function appendClaim(lines: string[], heading: string, claims: TopicKnowledgeClaim[]): void {
  if (claims.length === 0) return;
  lines.push(`## ${heading}`, '');
  for (const claim of claims) {
    lines.push(`- ${claim.statement} **(${claim.epistemicStatus})**${evidenceSuffix(claim.evidenceRecordIds)}`);
  }
  lines.push('');
}

function evidenceSuffix(recordIds: string[]): string {
  return recordIds.length === 0 ? ' (no direct evidence)' : ` (evidence: ${recordIds.join(', ')})`;
}

function allEvidenceRecordIds(knowledge: TopicKnowledge): string[] {
  return allTopicEvidenceRecordIds(knowledge);
}

function knowledgeCoverage(knowledge: TopicKnowledge, evidenceRecordCount: number): TopicKnowledgeArtifact['coverage'] {
  const claims = collectClaims(knowledge);
  return {
    claimCount: claims.length,
    factCount: claims.filter((claim) => claim.epistemicStatus === 'fact').length,
    inferenceCount: claims.filter((claim) => claim.epistemicStatus === 'inference').length,
    unknownCount: claims.filter((claim) => claim.epistemicStatus === 'unknown').length,
    evidenceRecordCount,
  };
}

function collectClaims(knowledge: TopicKnowledge): TopicKnowledgeClaim[] {
  return allTopicKnowledgeClaims(knowledge);
}

function sha256(value: string): string {
  return createHash('sha256').update(value, 'utf8').digest('hex');
}
