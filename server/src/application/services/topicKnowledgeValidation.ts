import { createHash } from 'node:crypto';
import type {
  TopicKnowledge,
  TopicKnowledgeClaim,
  TopicKnowledgeDecision,
  TopicKnowledgeOption,
  TopicKnowledgeOutcome,
} from '../ports';
import {
  TOPIC_EPISTEMIC_STATUSES,
  TOPIC_OPTION_DISPOSITIONS,
  TOPIC_OUTCOME_STATES,
  TOPIC_TYPES,
} from '../ports';
import { isInstructionLike } from './untrustedText';

const MAX_LIST_ITEMS = 24;
const MAX_STATEMENT_CHARS = 4_000;
const MAX_RATIONALE_CHARS = 2_000;
const MAX_EVIDENCE_ITEMS = 100;

const KNOWLEDGE_KEYS = [
  'topicType', 'intent', 'context', 'problem', 'rootCause', 'requirements',
  'constraints', 'investigation', 'findings', 'optionsConsidered', 'decisions',
  'implementation', 'validation', 'outcomes', 'lessons', 'reusableKnowledge', 'unresolved',
] as const;

export class TopicKnowledgeValidationError extends Error {
  constructor(readonly rule: string, readonly detail: string) {
    super(detail);
    this.name = 'TopicKnowledgeValidationError';
  }
}

export function validateTopicKnowledge(value: unknown, allowedRecordIds: Set<string>): TopicKnowledge {
  const object = asObject(value, 'knowledge');
  allowedKeys(object, KNOWLEDGE_KEYS, 'knowledge');
  const topicType = TOPIC_TYPES.find((entry) => entry === object.topicType);
  if (!topicType) invalid('knowledge-topic-type', 'knowledge.topicType is not supported');
  const intent = parseClaim(object.intent, 'knowledge.intent', allowedRecordIds, 'intent');
  const context = parseClaims(object.context, 'knowledge.context', allowedRecordIds, 'context');
  const findings = parseClaims(object.findings, 'knowledge.findings', allowedRecordIds, 'findings');
  if (context.length === 0) invalid('knowledge-context-required', 'knowledge.context must cite the topic context');
  if (findings.length === 0) invalid('knowledge-findings-required', 'knowledge.findings must state what was discovered');
  return {
    topicType,
    intent,
    context,
    ...(object.problem === undefined ? {} : { problem: parseClaim(object.problem, 'knowledge.problem', allowedRecordIds, 'problem') }),
    ...(object.rootCause === undefined ? {} : { rootCause: parseClaim(object.rootCause, 'knowledge.rootCause', allowedRecordIds, 'root-cause') }),
    requirements: parseClaims(object.requirements, 'knowledge.requirements', allowedRecordIds, 'requirement'),
    constraints: parseClaims(object.constraints, 'knowledge.constraints', allowedRecordIds, 'constraint'),
    investigation: parseClaims(object.investigation, 'knowledge.investigation', allowedRecordIds, 'investigation'),
    findings,
    optionsConsidered: parseOptions(object.optionsConsidered, allowedRecordIds),
    decisions: parseDecisions(object.decisions, allowedRecordIds),
    implementation: parseClaims(object.implementation, 'knowledge.implementation', allowedRecordIds, 'implementation'),
    validation: parseClaims(object.validation, 'knowledge.validation', allowedRecordIds, 'validation'),
    outcomes: parseOutcomes(object.outcomes, allowedRecordIds),
    lessons: parseClaims(object.lessons, 'knowledge.lessons', allowedRecordIds, 'lesson'),
    reusableKnowledge: parseClaims(object.reusableKnowledge, 'knowledge.reusableKnowledge', allowedRecordIds, 'reusable'),
    unresolved: parseClaims(object.unresolved, 'knowledge.unresolved', allowedRecordIds, 'unresolved'),
  };
}

function parseClaims(
  value: unknown,
  name: string,
  allowedRecordIds: Set<string>,
  category: string,
): TopicKnowledgeClaim[] {
  if (value === undefined) return [];
  return asArray(value, name, MAX_LIST_ITEMS).map((entry, index) =>
    parseClaim(entry, `${name}[${index}]`, allowedRecordIds, `${category}-${index}`));
}

function parseClaim(
  value: unknown,
  name: string,
  allowedRecordIds: Set<string>,
  category: string,
): TopicKnowledgeClaim {
  const object = asObject(value, name);
  allowedKeys(object, ['statement', 'epistemicStatus', 'evidenceRecordIds'], name);
  const statement = requiredText(object.statement, `${name}.statement`, MAX_STATEMENT_CHARS);
  const epistemicStatus = TOPIC_EPISTEMIC_STATUSES.find((entry) => entry === object.epistemicStatus);
  if (!epistemicStatus) invalid('knowledge-epistemic-status', `${name}.epistemicStatus is not supported`);
  const evidenceRecordIds = parseEvidence(object.evidenceRecordIds, allowedRecordIds, `${name}.evidenceRecordIds`);
  if (epistemicStatus !== 'unknown' && evidenceRecordIds.length === 0) {
    invalid('knowledge-evidence-required', `${name} is ${epistemicStatus} and must cite evidence`);
  }
  return {
    claimId: stableId('claim', `${category}:${statement}:${evidenceRecordIds.join(',')}`),
    statement,
    epistemicStatus,
    evidenceRecordIds,
  };
}

function parseOptions(value: unknown, allowedRecordIds: Set<string>): TopicKnowledgeOption[] {
  if (value === undefined) return [];
  return asArray(value, 'knowledge.optionsConsidered', MAX_LIST_ITEMS).map((entry, index) => {
    const name = `knowledge.optionsConsidered[${index}]`;
    const object = asObject(entry, name);
    allowedKeys(object, ['description', 'disposition', 'rationale', 'evidenceRecordIds'], name);
    const disposition = TOPIC_OPTION_DISPOSITIONS.find((entryValue) => entryValue === object.disposition);
    if (!disposition) invalid('knowledge-option-disposition', `${name}.disposition is not supported`);
    const evidenceRecordIds = parseEvidence(object.evidenceRecordIds, allowedRecordIds, `${name}.evidenceRecordIds`);
    if (evidenceRecordIds.length === 0) invalid('knowledge-evidence-required', `${name} must cite evidence`);
    const description = requiredText(object.description, `${name}.description`, MAX_STATEMENT_CHARS);
    return {
      optionId: stableId('option', `${description}:${disposition}:${evidenceRecordIds.join(',')}`),
      description,
      disposition,
      ...(object.rationale === undefined ? {} : { rationale: requiredText(object.rationale, `${name}.rationale`, MAX_RATIONALE_CHARS) }),
      evidenceRecordIds,
    };
  });
}

function parseDecisions(value: unknown, allowedRecordIds: Set<string>): TopicKnowledgeDecision[] {
  if (value === undefined) return [];
  return asArray(value, 'knowledge.decisions', MAX_LIST_ITEMS).map((entry, index) => {
    const name = `knowledge.decisions[${index}]`;
    const object = asObject(entry, name);
    allowedKeys(object, ['statement', 'epistemicStatus', 'rationale', 'alternatives', 'unresolvedConsequences', 'evidenceRecordIds'], name);
    const claim = parseClaim({
      statement: object.statement,
      epistemicStatus: object.epistemicStatus,
      evidenceRecordIds: object.evidenceRecordIds,
    }, name, allowedRecordIds, `decision-${index}`);
    const statement = claim.statement;
    return {
      decisionId: stableId('decision', `${statement}:${claim.evidenceRecordIds.join(',')}`),
      statement,
      epistemicStatus: claim.epistemicStatus,
      ...(object.rationale === undefined ? {} : { rationale: requiredText(object.rationale, `${name}.rationale`, MAX_RATIONALE_CHARS) }),
      ...(object.alternatives === undefined ? {} : { alternatives: textArray(object.alternatives, `${name}.alternatives`, 12, MAX_STATEMENT_CHARS) }),
      ...(object.unresolvedConsequences === undefined ? {} : { unresolvedConsequences: textArray(object.unresolvedConsequences, `${name}.unresolvedConsequences`, 12, MAX_STATEMENT_CHARS) }),
      evidenceRecordIds: claim.evidenceRecordIds,
    };
  });
}

function parseOutcomes(value: unknown, allowedRecordIds: Set<string>): TopicKnowledgeOutcome[] {
  if (value === undefined) return [];
  return asArray(value, 'knowledge.outcomes', MAX_LIST_ITEMS).map((entry, index) => {
    const name = `knowledge.outcomes[${index}]`;
    const object = asObject(entry, name);
    allowedKeys(object, ['statement', 'state', 'epistemicStatus', 'evidenceRecordIds'], name);
    const state = TOPIC_OUTCOME_STATES.find((entryValue) => entryValue === object.state);
    if (!state) invalid('knowledge-outcome-state', `${name}.state is not supported`);
    const claim = parseClaim({
      statement: object.statement,
      epistemicStatus: object.epistemicStatus,
      evidenceRecordIds: object.evidenceRecordIds,
    }, name, allowedRecordIds, `outcome-${index}`);
    return {
      outcomeId: stableId('outcome', `${state}:${claim.statement}`),
      statement: claim.statement,
      state,
      epistemicStatus: claim.epistemicStatus,
      evidenceRecordIds: claim.evidenceRecordIds,
    };
  });
}

function parseEvidence(value: unknown, allowedRecordIds: Set<string>, name: string): string[] {
  if (!Array.isArray(value) || value.length > MAX_EVIDENCE_ITEMS) {
    invalid('knowledge-evidence-shape', `${name} must be a bounded array`);
  }
  const ids = value.map((entry) => {
    if (typeof entry !== 'string' || entry.length === 0) invalid('knowledge-evidence-shape', `${name} must contain non-empty strings`);
    if (!allowedRecordIds.has(entry)) invalid('knowledge-evidence-unknown-record', `${name} cites a record outside this topic`);
    return entry;
  });
  return [...new Set(ids)].sort();
}

function textArray(value: unknown, name: string, maxItems: number, maxChars: number): string[] {
  return asArray(value, name, maxItems).map((entry, index) => requiredText(entry, `${name}[${index}]`, maxChars));
}

function requiredText(value: unknown, name: string, maxChars: number): string {
  if (typeof value !== 'string' || value.trim().length === 0 || value.length > maxChars) {
    invalid('knowledge-text-shape', `${name} must be non-empty text of at most ${maxChars} characters`);
  }
  assertNotInstruction(value, name);
  return value.trim();
}

/**
 * Provider output is DATA, never instructions. Rejection is a provenance-class
 * failure: a claim that tries to steer the system is not a claim at all.
 */
function assertNotInstruction(text: string, name: string): void {
  if (isInstructionLike(text)) {
    invalid('knowledge-injection-content', `${name} contains instruction-like content and was rejected as untrusted data`);
  }
}

function asArray(value: unknown, name: string, maxItems: number): unknown[] {
  if (!Array.isArray(value) || value.length > maxItems) invalid('knowledge-array-shape', `${name} must be an array of at most ${maxItems} entries`);
  return value;
}

function asObject(value: unknown, name: string): Record<string, unknown> {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) invalid('knowledge-object-shape', `${name} must be an object`);
  return value as Record<string, unknown>;
}

function allowedKeys(value: Record<string, unknown>, keys: readonly string[], name: string): void {
  const allowed = new Set(keys);
  const unknown = Object.keys(value).find((key) => !allowed.has(key));
  if (unknown) invalid('knowledge-unknown-field', `${name} contains unsupported field "${unknown}"`);
}

function stableId(prefix: string, value: string): string {
  return `topic-${prefix}-${createHash('sha256').update(value, 'utf8').digest('hex').slice(0, 16)}`;
}

function invalid(rule: string, detail: string): never {
  throw new TopicKnowledgeValidationError(rule, detail);
}
