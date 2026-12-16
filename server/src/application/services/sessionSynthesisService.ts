import { createHash } from 'node:crypto';
import { AI_CONFIDENCE_CEILING } from '../../../../src/domain';
import type { Session } from '../../../../src/domain';
import type {
  SessionClaim,
  SessionContradiction,
  SessionContext,
  SessionDecision,
  SessionEpistemicStatus,
  SessionEvidenceRef,
  SessionIntent,
  SessionKnowledgeStructure,
  SessionOutcome,
  SessionProblem,
  SessionSynthesisCoverage,
  SessionSynthesisPartialReason,
  SessionSynthesisPort,
  SessionSynthesisProposal,
  SessionSynthesisRequest,
  SessionSynthesisResult,
  SessionSynthesisTopicInput,
  SessionTopicReference,
  SessionTopicRelationship,
  TopicCandidate,
} from '../ports';
import {
  SESSION_INTENT_CATEGORIES,
  SESSION_TOPIC_RELATIONSHIP_TYPES,
  TOPIC_EPISTEMIC_STATUSES,
} from '../ports';
import { LLMProviderError, ValidationError } from '../errors';
import {
  buildSessionKnowledgeArtifact,
  SESSION_SYNTHESIS_MAX_INPUT_CHARS,
  SESSION_SYNTHESIS_MAX_TOPICS,
} from './sessionKnowledgeArtifact';
import { isInstructionLike } from './untrustedText';

export const SESSION_SYNTHESIS_PROMPT_VERSION = 'phase12-session-synthesis-v2';

const MAX_PROPOSAL_CHARS = 1_000_000;
const MAX_TEXT_CHARS = 4_000;
const MAX_LIST_ITEMS = 24;
const MAX_RELATIONSHIPS = 100;
const MAX_CONTRADICTION_STATEMENTS = 2;

/**
 * Relationship types whose semantics are directional: `A depends_on B` differs
 * from `B depends_on A`, so both endpoints must be evidenced independently.
 */
const DIRECTIONAL_RELATIONSHIP_TYPES = new Set([
  'depends_on', 'enables', 'affects', 'derives_from', 'informs', 'implements', 'validates',
]);

const GENERIC_CLAIM_KEYS = ['statement', 'epistemicStatus', 'evidence', 'confidence'] as const;
const SESSION_PROPOSAL_KEYS = [
  'executiveSummary', 'sessionIntent', 'context', 'topicRelationships',
  'majorFindings', 'businessRules', 'decisions', 'problems', 'outcomes',
  'dependencies', 'constraints', 'contradictions', 'openQuestions',
  'validationEvidence', 'reusableKnowledge',
] as const;

export class SessionSynthesisService {
  constructor(private readonly provider: SessionSynthesisPort) {}

  get identity(): { provider: string } {
    return this.provider.identity;
  }

  async synthesize(session: Session, candidates: TopicCandidate[]): Promise<SessionSynthesisResult> {
    const valid = candidates.filter((candidate) => candidate.status === 'valid');
    if (valid.length === 0) {
      return this.unavailable(coverageFor(candidates), 'no-topic-artifacts');
    }

    // The input budget is enforced by the APPLICATION, not the provider. A
    // session too large to synthesize whole still yields an honest partial
    // result that names what it left out, rather than failing or lying.
    const { included, omitted, reason } = selectWithinBudget(valid);
    const available = included
      .filter((candidate) => candidate.artifact !== undefined)
      .sort((left, right) => left.sourceSequenceRange.first - right.sourceSequenceRange.first);

    if (available.length === 0) {
      return this.unavailable(coverageFor(candidates, reason, omitted.map((c) => c.id)), 'no-topic-artifacts');
    }

    const coverage = coverageFor(candidates, reason, omitted.map((candidate) => candidate.id), available.length);
    const request = buildSessionSynthesisRequest(session, available);
    const startedAt = Date.now();

    let outcome: Awaited<ReturnType<SessionSynthesisPort['synthesizeSession']>>;
    try {
      outcome = await this.provider.synthesizeSession(request, {
        promptVersion: SESSION_SYNTHESIS_PROMPT_VERSION,
      });
    } catch (error) {
      throw error;
    }

    const structure = validateSessionProposal(outcome.proposal, available, coverage);
    const artifact = buildSessionKnowledgeArtifact({
      session,
      structure,
      coverage,
      provider: outcome.meta.provider,
      ...(outcome.meta.model !== undefined ? { model: outcome.meta.model } : {}),
      promptVersion: SESSION_SYNTHESIS_PROMPT_VERSION,
    });
    const incomplete = coverage.missingCount > 0 || coverage.omittedCount > 0;
    return {
      status: incomplete ? 'partial' : 'available',
      coverage,
      artifact,
      meta: {
        provider: outcome.meta.provider,
        ...(outcome.meta.model !== undefined ? { model: outcome.meta.model } : {}),
        promptVersion: SESSION_SYNTHESIS_PROMPT_VERSION,
        durationMs: outcome.meta.durationMs || Date.now() - startedAt,
      },
    };
  }

  private unavailable(
    coverage: SessionSynthesisCoverage,
    reason: 'no-topic-artifacts',
  ): SessionSynthesisResult {
    return {
      status: 'unavailable',
      reason,
      coverage,
      meta: {
        provider: this.provider.identity.provider,
        promptVersion: SESSION_SYNTHESIS_PROMPT_VERSION,
        durationMs: 0,
      },
    };
  }
}

/**
 * Deterministically selects which validated topics fit the synthesis budget.
 * Topics are taken in capture order and the remainder is reported, never
 * silently dropped.
 */
function selectWithinBudget(valid: TopicCandidate[]): {
  included: TopicCandidate[];
  omitted: TopicCandidate[];
  reason?: SessionSynthesisPartialReason;
} {
  const ordered = [...valid].sort((left, right) => left.sourceSequenceRange.first - right.sourceSequenceRange.first);
  const capped = ordered.length > SESSION_SYNTHESIS_MAX_TOPICS
    ? ordered.slice(0, SESSION_SYNTHESIS_MAX_TOPICS)
    : ordered;

  let chars = 0;
  const included: TopicCandidate[] = [];
  const omitted: TopicCandidate[] = [];
  for (const candidate of capped) {
    const artifact = candidate.artifact;
    if (artifact === undefined) {
      included.push(candidate);
      continue;
    }
    const cost = JSON.stringify(artifact.knowledge).length + artifact.title.length + artifact.summary.length;
    if (included.length > 0 && chars + cost > SESSION_SYNTHESIS_MAX_INPUT_CHARS) {
      omitted.push(candidate);
      continue;
    }
    chars += cost;
    included.push(candidate);
  }
  for (const candidate of ordered.slice(SESSION_SYNTHESIS_MAX_TOPICS)) omitted.push(candidate);
  return {
    included,
    omitted,
    ...(omitted.length > 0 ? { reason: 'input_budget_exceeded' as const } : {}),
  };
}

export function buildSessionSynthesisRequest(
  session: Session,
  artifacts: TopicCandidate[],
): SessionSynthesisRequest {
  const topics: SessionSynthesisTopicInput[] = artifacts.map((candidate) => {
    const artifact = candidate.artifact;
    if (!artifact) throw new ValidationError('A session synthesis topic must carry a Phase 11 artifact');
    return {
      candidateId: candidate.id,
      topicId: artifact.topicId,
      artifactId: artifact.artifactId,
      artifactVersion: artifact.artifactVersion,
      title: artifact.title,
      summary: artifact.summary,
      knowledge: artifact.knowledge,
      knowledgeHash: artifact.knowledgeHash,
      coverage: artifact.coverage,
      sourceRecordIds: [...artifact.sourceRecordIds],
      sourceFingerprint: artifact.sourceFingerprint,
      documentHash: artifact.documentHash,
      sources: artifact.sources.map((source) => ({ ...source })),
    };
  });
  return {
    session: {
      id: session.id,
      title: session.title,
      startedAt: session.startedAt,
      projectId: session.projectId,
    },
    topics,
  };
}

export function coverageFor(
  candidates: TopicCandidate[],
  reason?: SessionSynthesisPartialReason,
  omittedCandidateIds: string[] = [],
  includedCount?: number,
): SessionSynthesisCoverage {
  const valid = candidates.filter((candidate) => candidate.status === 'valid');
  const missing = valid.filter((candidate) => candidate.artifact === undefined);
  const included = includedCount ?? valid.length - missing.length;
  return {
    topicCount: valid.length,
    artifactCount: valid.length - missing.length,
    includedCount: included,
    missingCount: missing.length,
    missingCandidateIds: missing.map((candidate) => candidate.id).sort(),
    omittedCount: new Set(omittedCandidateIds).size,
    omittedCandidateIds: [...new Set(omittedCandidateIds)].sort(),
    ...(reason !== undefined ? { reason } : {}),
  };
}

export function validateSessionProposal(
  proposal: SessionSynthesisProposal,
  artifacts: TopicCandidate[],
  coverage: SessionSynthesisCoverage,
): SessionKnowledgeStructure {
  const object = asObject(proposal, 'session proposal');
  let serialized = '';
  try {
    serialized = JSON.stringify(object);
  } catch {
    throw malformed('session proposal could not be inspected');
  }
  if (serialized.length > MAX_PROPOSAL_CHARS) throw malformed('session proposal exceeded the size limit');
  allowedKeys(object, SESSION_PROPOSAL_KEYS, 'session proposal');
  const topicRefs = artifacts.map(toTopicReference);
  const topicIds = new Set(topicRefs.map((topic) => topic.topicId));
  const recordIds = new Set(topicRefs.flatMap((topic) => topic.sourceRecordIds));
  const context = {
    topicIds,
    recordIds,
    topicRecordIds: new Map(topicRefs.map((topic) => [topic.topicId, new Set(topic.sourceRecordIds)])),
  };
  const structure: SessionKnowledgeStructure = {
    executiveSummary: requiredText(object.executiveSummary, 'executiveSummary', 8_000),
    sessionIntent: parseIntent(object.sessionIntent),
    context: parseContext(object.context),
    topics: topicRefs,
    topicRelationships: parseRelationships(object.topicRelationships, context),
    majorFindings: parseClaims(object.majorFindings, 'majorFindings', context),
    businessRules: parseClaims(object.businessRules, 'businessRules', context),
    decisions: parseDecisions(object.decisions, context),
    problems: parseProblems(object.problems, context),
    outcomes: parseOutcomes(object.outcomes, context),
    dependencies: parseClaims(object.dependencies, 'dependencies', context),
    constraints: parseClaims(object.constraints, 'constraints', context),
    contradictions: parseContradictions(object.contradictions, context),
    openQuestions: parseClaims(object.openQuestions, 'openQuestions', context),
    validationEvidence: parseClaims(object.validationEvidence, 'validationEvidence', context),
    reusableKnowledge: parseClaims(object.reusableKnowledge, 'reusableKnowledge', context),
  };
  if (structure.executiveSummary.length === 0) {
    throw new LLMProviderError('malformed_response', 'session executive summary is empty');
  }
  if (coverage.topicCount === 0) {
    throw new LLMProviderError('malformed_response', 'session synthesis has no validated topic coverage');
  }
  return structure;
}

function toTopicReference(candidate: TopicCandidate): SessionTopicReference {
  const artifact = candidate.artifact;
  if (!artifact) throw new ValidationError('Candidate artifact is missing');
  return {
    candidateId: candidate.id,
    topicId: artifact.topicId,
    artifactId: artifact.artifactId,
    artifactVersion: artifact.artifactVersion,
    title: candidate.title,
    summary: candidate.summary,
    sourceRecordIds: [...artifact.sourceRecordIds],
    sourceFingerprint: artifact.sourceFingerprint,
    documentHash: artifact.documentHash,
    knowledgeHash: artifact.knowledgeHash,
  };
}

function parseIntent(value: unknown): SessionIntent {
  const object = asObject(value, 'sessionIntent');
  allowedKeys(object, ['category', 'statement', 'epistemicStatus', 'confidence'], 'sessionIntent');
  const category = typeof object.category === 'string'
    ? SESSION_INTENT_CATEGORIES.find((entry) => entry === object.category)
    : undefined;
  if (!category) throw malformed('sessionIntent.category is not a supported value');
  // Intent is the field most likely to be invented, so it is labelled explicitly
  // and an 'unknown' category can never carry a confident 'fact' claim.
  const epistemicStatus = epistemic(object.epistemicStatus, 'sessionIntent.epistemicStatus');
  if (category === 'unknown' && epistemicStatus === 'fact') {
    throw malformed('sessionIntent cannot be a fact when its category is unknown');
  }
  return {
    category,
    statement: requiredText(object.statement, 'sessionIntent.statement'),
    epistemicStatus,
    ...confidence(object.confidence, 'sessionIntent.confidence'),
  };
}

function parseContext(value: unknown): SessionContext {
  if (value === undefined) return {};
  const object = asObject(value, 'context');
  allowedKeys(object, ['triggeringRequest', 'startingState', 'requestedOutcome', 'affectedSystem', 'projectContext'], 'context');
  const output: SessionContext = {};
  for (const key of ['triggeringRequest', 'startingState', 'requestedOutcome', 'affectedSystem', 'projectContext'] as const) {
    if (object[key] !== undefined) output[key] = requiredText(object[key], `context.${key}`);
  }
  return output;
}

function parseRelationships(value: unknown, context: EvidenceContext): SessionTopicRelationship[] {
  if (value === undefined) return [];
  const entries = asArray(value, 'topicRelationships', MAX_RELATIONSHIPS);
  return entries.map((entry, index) => {
    const name = `topicRelationships[${index}]`;
    const object = asObject(entry, name);
    allowedKeys(object, ['fromTopicId', 'toTopicId', 'type', 'statement', 'epistemicStatus', 'evidence'], name);
    const fromTopicId = topicId(object.fromTopicId, context, `${name}.fromTopicId`);
    const toTopicId = topicId(object.toTopicId, context, `${name}.toTopicId`);
    if (fromTopicId === toTopicId) throw malformed(`${name} cannot point to itself`);
    const type = SESSION_TOPIC_RELATIONSHIP_TYPES.find((entryType) => entryType === object.type);
    if (!type) throw malformed(`${name}.type is not supported`);
    const evidence = parseEvidence(object.evidence, context, `${name}.evidence`);
    assertRelationshipRecords(evidence, fromTopicId, toTopicId, context, name);
    // A directional relationship is only meaningful when BOTH endpoints are
    // evidenced. Symmetric types (shares_*, conflicts_with) may cite either.
    const cited = new Set(evidence.flatMap((ref) => ref.topicIds));
    if (DIRECTIONAL_RELATIONSHIP_TYPES.has(type) && !(cited.has(fromTopicId) && cited.has(toTopicId))) {
      throw malformed(`${name} must cite both of its topics because "${type}" is directional`);
    }
    if (!cited.has(fromTopicId) && !cited.has(toTopicId)) {
      throw malformed(`${name} must cite at least one contributing topic`);
    }
    const statement = requiredText(object.statement, `${name}.statement`);
    const epistemicStatus = epistemic(object.epistemicStatus, `${name}.epistemicStatus`);
    assertClaimEvidence(epistemicStatus, evidence, `${name}.epistemicStatus`);
    return {
      relationshipId: stableId('relationship', `${fromTopicId}:${toTopicId}:${type}:${statement}`),
      fromTopicId,
      toTopicId,
      type,
      statement,
      epistemicStatus,
      evidence,
    };
  });
}

function parseClaims(value: unknown, name: string, context: EvidenceContext): SessionClaim[] {
  if (value === undefined) return [];
  return asArray(value, name, MAX_LIST_ITEMS).map((entry, index) => {
    const object = asObject(entry, `${name}[${index}]`);
    allowedKeys(object, GENERIC_CLAIM_KEYS, `${name}[${index}]`);
    const statement = requiredText(object.statement, `${name}[${index}].statement`);
    const epistemicStatus = epistemic(object.epistemicStatus, `${name}[${index}].epistemicStatus`);
    const evidence = parseEvidence(object.evidence, context, `${name}[${index}].evidence`);
    assertClaimEvidence(epistemicStatus, evidence, `${name}[${index}].epistemicStatus`);
    return {
      claimId: stableId(name, statement),
      statement,
      epistemicStatus,
      evidence,
      ...confidence(object.confidence, `${name}[${index}].confidence`),
    };
  });
}

/**
 * Epistemic discipline: only an explicit `unknown` may stand without evidence.
 *
 * A `fact` or `inference` must trace the full provenance chain
 * Session -> TopicKnowledgeArtifact -> Claim -> Source record. Citing a topic
 * alone is not enough: a topic id is a pointer, not evidence. This is what
 * makes it impossible for the system to promote an unsupported statement to
 * fact, or to leave an inference looking like a verified observation.
 */
function assertClaimEvidence(
  status: SessionEpistemicStatus,
  evidence: SessionEvidenceRef[],
  name: string,
): void {
  if (status === 'unknown') return;
  if (evidence.length === 0) {
    throw malformed(`${name} is "${status}" and must cite Phase 11 evidence`);
  }
  if (!evidence.some((ref) => ref.sourceRecordIds.length > 0)) {
    throw malformed(
      `${name} is "${status}" and must cite at least one source record, not only a topic pointer`,
    );
  }
}

function parseDecisions(value: unknown, context: EvidenceContext): SessionDecision[] {
  if (value === undefined) return [];
  return asArray(value, 'decisions', MAX_LIST_ITEMS).map((entry, index) => {
    const name = `decisions[${index}]`;
    const object = asObject(entry, name);
    allowedKeys(object, ['statement', 'epistemicStatus', 'context', 'reason', 'affectedTopicIds', 'alternatives', 'unresolvedConsequences', 'evidence', 'confidence'], name);
    const statement = requiredText(object.statement, `${name}.statement`);
    const epistemicStatus = epistemic(object.epistemicStatus, `${name}.epistemicStatus`);
    const evidence = parseEvidence(object.evidence, context, `${name}.evidence`);
    assertClaimEvidence(epistemicStatus, evidence, `${name}.epistemicStatus`);
    return {
      decisionId: stableId('decision', statement),
      statement,
      epistemicStatus,
      ...optionalText(object.context, `${name}.context`),
      ...optionalText(object.reason, `${name}.reason`),
      affectedTopicIds: topicIdArray(object.affectedTopicIds, context, `${name}.affectedTopicIds`),
      alternatives: textArray(object.alternatives, `${name}.alternatives`),
      unresolvedConsequences: textArray(object.unresolvedConsequences, `${name}.unresolvedConsequences`),
      evidence,
      ...confidence(object.confidence, `${name}.confidence`),
    };
  });
}

function parseProblems(value: unknown, context: EvidenceContext): SessionProblem[] {
  if (value === undefined) return [];
  return asArray(value, 'problems', MAX_LIST_ITEMS).map((entry, index) => {
    const name = `problems[${index}]`;
    const object = asObject(entry, name);
    allowedKeys(object, ['statement', 'status', 'observedBehavior', 'rootCause', 'impact', 'resolution', 'evidence'], name);
    const statement = requiredText(object.statement, `${name}.statement`);
    const rootCause = object.rootCause === undefined
      ? undefined
      : parseClaim(object.rootCause, `${name}.rootCause`, context, 'problem-root-cause');
    const evidence = parseEvidence(object.evidence, context, `${name}.evidence`);
    assertClaimEvidence('fact', evidence, `${name}.evidence`);
    return {
      problemId: stableId('problem', statement),
      statement,
      status: problemStatus(object.status, `${name}.status`),
      ...optionalText(object.observedBehavior, `${name}.observedBehavior`),
      ...(rootCause !== undefined ? { rootCause } : {}),
      ...optionalText(object.impact, `${name}.impact`),
      ...optionalText(object.resolution, `${name}.resolution`),
      evidence,
    };
  });
}

function parseOutcomes(value: unknown, context: EvidenceContext): SessionOutcome[] {
  if (value === undefined) return [];
  return asArray(value, 'outcomes', MAX_LIST_ITEMS).map((entry, index) => {
    const name = `outcomes[${index}]`;
    const object = asObject(entry, name);
    allowedKeys(object, ['statement', 'status', 'epistemicStatus', 'evidence'], name);
    const statement = requiredText(object.statement, `${name}.statement`);
    const status = outcomeStatus(object.status, `${name}.status`);
    const epistemicStatus = epistemic(object.epistemicStatus, `${name}.epistemicStatus`);
    const evidence = parseEvidence(object.evidence, context, `${name}.evidence`);
    // A session outcome must never be reported as verified without evidence.
    if (status === 'verified') assertClaimEvidence('fact', evidence, `${name}.evidence`);
    else assertClaimEvidence(epistemicStatus, evidence, `${name}.epistemicStatus`);
    return {
      outcomeId: stableId('outcome', `${status}:${statement}`),
      statement,
      status,
      epistemicStatus,
      evidence,
    };
  });
}

function parseContradictions(value: unknown, context: EvidenceContext): SessionContradiction[] {
  if (value === undefined) return [];
  return asArray(value, 'contradictions', MAX_LIST_ITEMS).map((entry, index) => {
    const object = asObject(entry, `contradictions[${index}]`);
    allowedKeys(object, ['statements', 'affectedTopicIds', 'sourceRecordIds', 'status', 'resolution'], `contradictions[${index}]`);
    const statementEntries = asArray(object.statements, `contradictions[${index}].statements`, MAX_CONTRADICTION_STATEMENTS);
    if (statementEntries.length !== MAX_CONTRADICTION_STATEMENTS) throw malformed('a contradiction must contain exactly two statements');
    const statements = statementEntries.map((statementEntry, statementIndex) => {
      const statementObject = asObject(statementEntry, `contradictions[${index}].statements[${statementIndex}]`);
      allowedKeys(statementObject, ['statement', 'evidence'], `contradictions[${index}].statements[${statementIndex}]`);
      return {
        statement: requiredText(statementObject.statement, `contradictions[${index}].statements[${statementIndex}].statement`),
        evidence: parseEvidence(statementObject.evidence, context, `contradictions[${index}].statements[${statementIndex}].evidence`),
      };
    });
    const status = contradictionStatus(object.status, `contradictions[${index}].status`);
    const affectedTopicIds = topicIdArray(object.affectedTopicIds, context, `contradictions[${index}].affectedTopicIds`);
    if (affectedTopicIds.length < 2) throw malformed('a contradiction must affect at least two topics');
    const resolution = optionalText(object.resolution, `contradictions[${index}].resolution`);
    if (status === 'resolved' && !resolution) throw malformed('resolved contradictions require a resolution');
    return {
      contradictionId: stableId('contradiction', statements.map((entry) => entry.statement).join('|')),
      statements,
      affectedTopicIds,
      sourceRecordIds: recordIdArray(object.sourceRecordIds, context, `contradictions[${index}].sourceRecordIds`),
      status,
      ...resolution,
    };
  });
}

function parseClaim(value: unknown, name: string, context: EvidenceContext, prefix: string): SessionClaim {
  const object = asObject(value, name);
  allowedKeys(object, GENERIC_CLAIM_KEYS, name);
  const statement = requiredText(object.statement, `${name}.statement`);
  const epistemicStatus = epistemic(object.epistemicStatus, `${name}.epistemicStatus`);
  const evidence = parseEvidence(object.evidence, context, `${name}.evidence`);
  assertClaimEvidence(epistemicStatus, evidence, `${name}.epistemicStatus`);
  return {
    claimId: stableId(prefix, statement),
    statement,
    epistemicStatus,
    evidence,
    ...confidence(object.confidence, `${name}.confidence`),
  };
}

interface EvidenceContext {
  topicIds: Set<string>;
  recordIds: Set<string>;
  topicRecordIds: Map<string, Set<string>>;
}

function parseEvidence(value: unknown, context: EvidenceContext, name: string): SessionEvidenceRef[] {
  const entries = asArray(value, name, 20);
  if (entries.length === 0) throw malformed(`${name} must cite evidence`);
  return entries.map((entry, index) => {
    const object = asObject(entry, `${name}[${index}]`);
    allowedKeys(object, ['topicIds', 'sourceRecordIds'], `${name}[${index}]`);
    const topics = topicIdArray(object.topicIds, context, `${name}[${index}].topicIds`);
    const records = recordIdArray(object.sourceRecordIds, context, `${name}[${index}].sourceRecordIds`);
    if (topics.length === 0 && records.length === 0) throw malformed(`${name}[${index}] must cite a topic or source record`);
    return { topicIds: topics, sourceRecordIds: records };
  });
}

function topicId(value: unknown, context: EvidenceContext, name: string): string {
  if (typeof value !== 'string' || !context.topicIds.has(value)) throw malformed(`${name} is not a contributing topic`);
  return value;
}

function topicIdArray(value: unknown, context: EvidenceContext, name: string): string[] {
  return unique(asStringArray(value, name, MAX_LIST_ITEMS).map((entry) => topicId(entry, context, name)));
}

function recordIdArray(value: unknown, context: EvidenceContext, name: string): string[] {
  if (value === undefined) return [];
  return unique(asStringArray(value, name, 100).map((entry) => {
    if (!context.recordIds.has(entry)) throw malformed(`${name} contains an unknown source record`);
    return entry;
  }));
}

function assertRelationshipRecords(
  evidence: SessionEvidenceRef[],
  fromTopicId: string,
  toTopicId: string,
  context: EvidenceContext,
  name: string,
): void {
  const allowed = new Set([
    ...(context.topicRecordIds.get(fromTopicId) ?? []),
    ...(context.topicRecordIds.get(toTopicId) ?? []),
  ]);
  const cited = evidence.flatMap((entry) => entry.sourceRecordIds);
  if (cited.some((recordId) => !allowed.has(recordId))) {
    throw malformed(`${name} cites a source record outside its relationship topics`);
  }
}

function epistemic(value: unknown, name: string): SessionEpistemicStatus {
  const status = TOPIC_EPISTEMIC_STATUSES.find((entry) => entry === value);
  if (!status) {
    throw malformed(`${name} must be one of ${TOPIC_EPISTEMIC_STATUSES.join(', ')}`);
  }
  return status;
}

function problemStatus(value: unknown, name: string): SessionProblem['status'] {
  if (value === 'open' || value === 'resolved' || value === 'unresolved') return value;
  throw malformed(`${name} is not supported`);
}

function outcomeStatus(value: unknown, name: string): SessionOutcome['status'] {
  if (value === 'planned' || value === 'in_progress' || value === 'completed' || value === 'verified' || value === 'unresolved' || value === 'deferred') return value;
  throw malformed(`${name} is not supported`);
}

function contradictionStatus(value: unknown, name: string): SessionContradiction['status'] {
  if (value === 'unresolved' || value === 'resolved') return value;
  throw malformed(`${name} is not supported`);
}

function confidence(value: unknown, name: string): { confidence?: number } {
  if (value === undefined) return {};
  if (typeof value !== 'number' || !Number.isFinite(value) || value < 0 || value > 1) throw malformed(`${name} must be between 0 and 1`);
  return { confidence: Math.min(value, AI_CONFIDENCE_CEILING) };
}

function requiredText(value: unknown, name: string, max = MAX_TEXT_CHARS): string {
  if (typeof value !== 'string' || value.trim().length === 0 || value.length > max) throw malformed(`${name} must be non-empty text of at most ${max} characters`);
  // Session-level text is provider-authored and untrusted. A conclusion that
  // tries to issue instructions is rejected, not rendered for a reviewer.
  if (isInstructionLike(value)) throw malformed(`${name} contains instruction-like content and was rejected as untrusted data`);
  return value.trim();
}

function optionalText(value: unknown, name: string): { [key: string]: string } {
  if (value === undefined) return {};
  return { [name.split('.').at(-1) as string]: requiredText(value, name) };
}

function textArray(value: unknown, name: string): string[] {
  if (value === undefined) return [];
  return asStringArray(value, name, MAX_LIST_ITEMS).map((entry, index) => requiredText(entry, `${name}[${index}]`));
}

function asStringArray(value: unknown, name: string, max: number): string[] {
  if (!Array.isArray(value) || value.length > max || value.some((entry) => typeof entry !== 'string' || entry.length === 0)) {
    throw malformed(`${name} must be an array of at most ${max} non-empty strings`);
  }
  return [...new Set(value as string[])];
}

function asArray(value: unknown, name: string, max: number): unknown[] {
  if (!Array.isArray(value) || value.length > max) throw malformed(`${name} must be an array of at most ${max} entries`);
  return value;
}

function asObject(value: unknown, name: string): Record<string, unknown> {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) throw malformed(`${name} must be an object`);
  return value as Record<string, unknown>;
}

function allowedKeys(value: Record<string, unknown>, keys: readonly string[], name: string): void {
  const allowed = new Set(keys);
  const unknown = Object.keys(value).find((key) => !allowed.has(key));
  if (unknown) throw malformed(`${name} contains unsupported field "${unknown}"`);
}

/**
 * Content-addressed identifier. The array index is deliberately NOT part of
 * the input: reordering the provider's output must not change identity, so a
 * reviewer comparing two runs sees stable ids for the same conclusion.
 */
function stableId(prefix: string, value: string): string {
  return `session-${prefix}-${sha256(value.trim().toLowerCase()).slice(0, 16)}`;
}

function unique(values: string[]): string[] {
  return [...new Set(values)].sort();
}

function malformed(message: string): LLMProviderError {
  return new LLMProviderError('malformed_response', message);
}

function sha256(value: string): string {
  return createHash('sha256').update(value, 'utf8').digest('hex');
}
