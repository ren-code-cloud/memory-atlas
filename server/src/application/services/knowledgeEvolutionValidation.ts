/**
 * Strict validation for the ONLY provider-contributed evolution event.
 *
 * The provider is untrusted. It may contribute `extended` (and, defensively,
 * other types) but:
 *   - it can NEVER assert `observed` (the caller downgrades to `inferred`)
 *   - it can NEVER invent an event type
 *   - it MUST cite evidence inside the candidate it was shown
 *   - it MUST NOT mint identifiers
 *   - confidence is capped at the AI ceiling
 *   - instruction-like content is rejected as untrusted data
 *
 * Follows the same trust model as Phase 11 topic knowledge and Phase 12 session
 * synthesis, and reuses the shared guard so the three layers cannot drift.
 */
import { AI_CONFIDENCE_CEILING } from '../../../../src/domain';
import type {
  KnowledgeEvolutionCandidateContext,
  KnowledgeEvolutionEventType,
  KnowledgeEvolutionProposal,
  KnowledgeEvolutionRejection,
  KnowledgeEvolutionStatus,
} from '../ports';
import { KNOWLEDGE_EVOLUTION_EVENT_TYPES, KNOWLEDGE_EVOLUTION_STATUSES } from '../ports';
import { isInstructionLike } from './untrustedText';

const MAX_EXPLANATION_CHARS = 2_000;
const MAX_EVIDENCE_ITEMS = 20;
const PROPOSAL_KEYS = ['candidateSessionId', 'eventType', 'status', 'explanation', 'confidence', 'evidenceRecordIds', 'targetMemoryId', 'observedAt'] as const;

export interface ValidatedEvolutionProposal {
  eventType: KnowledgeEvolutionEventType;
  status: KnowledgeEvolutionStatus;
  explanation: string;
  targetSessionId: string;
  targetMemoryId: string | null;
  observedAt: string | null;
  evidence: Array<{ kind: 'source_record'; sessionId: string; sourceRecordIds: string[]; detail: string }>;
  confidence?: number;
}

export function validateEvolutionProposals(
  proposals: KnowledgeEvolutionProposal[],
  candidates: KnowledgeEvolutionCandidateContext[],
  sourceMemoryId: string,
): { events: ValidatedEvolutionProposal[]; rejected: KnowledgeEvolutionRejection[] } {
  const bySession = new Map(candidates.map((candidate) => [candidate.laterSessionId, candidate]));
  const events: ValidatedEvolutionProposal[] = [];
  const rejected: KnowledgeEvolutionRejection[] = [];

  if (!Array.isArray(proposals) || proposals.length > 50) {
    rejected.push({
      stage: 'schema',
      rule: 'proposal-count',
      detail: 'evolution proposals must be a bounded array',
      source: sourceMemoryId,
    });
    return { events, rejected };
  }

  for (const proposal of proposals) {
    const object = asObject(proposal, 'evolution proposal');
    const unknownKey = Object.keys(object).find((key) => !(PROPOSAL_KEYS as readonly string[]).includes(key));
    if (unknownKey !== undefined) {
      rejected.push({
        stage: 'schema',
        rule: 'unknown-field',
        detail: `unsupported field "${unknownKey}"`,
        source: sourceMemoryId,
      });
      continue;
    }

    // The provider may only speak about a candidate it was actually shown.
    const rawSessionId = object.candidateSessionId;
    const candidate = typeof rawSessionId === 'string' ? bySession.get(rawSessionId) : undefined;
    if (candidate === undefined || typeof rawSessionId !== 'string') {
      rejected.push({
        stage: 'schema',
        rule: 'unknown-candidate-session',
        detail: `candidateSessionId ${String(rawSessionId)} was not submitted`,
        source: typeof rawSessionId === 'string' ? rawSessionId : sourceMemoryId,
      });
      continue;
    }
    // Narrowed: the proposal only ever addresses a real candidate session.
    const candidateSessionId: string = rawSessionId;

    const eventType = KNOWLEDGE_EVOLUTION_EVENT_TYPES.find((entry) => entry === object.eventType);
    if (!eventType) {
      rejected.push({
        stage: 'schema',
        rule: 'unsupported-event-type',
        detail: `eventType ${String(object.eventType)} is not a knowledge evolution event`,
        source: candidateSessionId,
      });
      continue;
    }

    const status = KNOWLEDGE_EVOLUTION_STATUSES.find((entry) => entry === object.status);
    if (!status) {
      rejected.push({
        stage: 'schema',
        rule: 'unsupported-status',
        detail: `status ${String(object.status)} is not a knowledge evolution status`,
        source: candidateSessionId,
      });
      continue;
    }

    const explanation = typeof object.explanation === 'string' ? object.explanation.trim() : '';
    if (explanation.length === 0 || explanation.length > MAX_EXPLANATION_CHARS) {
      rejected.push({
        stage: 'schema',
        rule: 'explanation-shape',
        detail: `explanation must be 1..${MAX_EXPLANATION_CHARS} characters`,
        source: candidateSessionId,
      });
      continue;
    }
    if (isInstructionLike(explanation)) {
      rejected.push({
        stage: 'schema',
        rule: 'injection-content',
        detail: 'explanation contains instruction-like content and was rejected as untrusted data',
        source: candidateSessionId,
      });
      continue;
    }

    // Evidence must be REAL records the candidate actually carried. A claim
    // with no record-level evidence is not accepted as an event.
    const allowedRecords = new Set(candidate.laterSourceRecordIds);
    const citedRecords = Array.isArray(object.evidenceRecordIds)
      ? object.evidenceRecordIds
      : [];
    if (citedRecords.length === 0 || citedRecords.length > MAX_EVIDENCE_ITEMS) {
      rejected.push({
        stage: 'evidence',
        rule: 'evidence-required',
        detail: 'an evolution event must cite at least one source record from the candidate session',
        source: candidateSessionId,
      });
      continue;
    }
    const records: string[] = [];
    let badRecord = false;
    for (const record of citedRecords) {
      if (typeof record !== 'string' || !allowedRecords.has(record)) {
        badRecord = true;
        break;
      }
      records.push(record);
    }
    if (badRecord) {
      rejected.push({
        stage: 'evidence',
        rule: 'evidence-outside-candidate',
        detail: 'evidence cites a record that the candidate session did not carry',
        source: candidateSessionId,
      });
      continue;
    }

    const targetMemoryId = object.targetMemoryId === undefined ? null : object.targetMemoryId;
    if (targetMemoryId !== null && (typeof targetMemoryId !== 'string' || targetMemoryId.length === 0)) {
      rejected.push({
        stage: 'schema',
        rule: 'target-memory-shape',
        detail: 'targetMemoryId must be a non-empty string when present',
        source: candidateSessionId,
      });
      continue;
    }

    let confidence: number | undefined;
    if (object.confidence !== undefined) {
      if (typeof object.confidence !== 'number' || !Number.isFinite(object.confidence) || object.confidence < 0 || object.confidence > 1) {
        rejected.push({
          stage: 'schema',
          rule: 'confidence-range',
          detail: 'confidence must be a finite number between 0 and 1',
          source: candidateSessionId,
        });
        continue;
      }
      confidence = Math.min(object.confidence, AI_CONFIDENCE_CEILING);
    }

    const observedAt = object.observedAt === undefined || object.observedAt === null
      ? null
      : typeof object.observedAt === 'string' && !Number.isNaN(Date.parse(object.observedAt))
        ? new Date(object.observedAt).toISOString()
        : null;

    events.push({
      eventType,
      status,
      explanation,
      targetSessionId: candidateSessionId,
      targetMemoryId: targetMemoryId as string | null,
      observedAt,
      evidence: [{
        kind: 'source_record',
        sessionId: candidateSessionId,
        sourceRecordIds: [...new Set(records)].sort(),
        detail: 'provider-cited later-session evidence',
      }],
      ...(confidence !== undefined ? { confidence } : {}),
    });
  }

  return { events, rejected };
}

function asObject(value: unknown, name: string): Record<string, unknown> {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) return {};
  void name;
  return value as Record<string, unknown>;
}
