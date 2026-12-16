/** Composes a topic candidate into an editable canonical proposal. */
import type { TopicCandidateView } from './topicApi';
import type { MemoryProposal } from './api';

/** Phase 8 relationship-analysis vocabulary (advisory recommendations). */
export type RecommendationKind = 'new' | 'related' | 'extends' | 'duplicate' | 'contradicts';

/**
 * Explicit, documented mapping from Phase 8 recommendation kinds to the
 * CANONICAL relationship taxonomy (src/domain). No new database types are
 * introduced by Phase 13 remediation:
 *
 *   related     -> related_to     (direct match)
 *   extends     -> references     (the newer knowledge cites/elaborates on the older)
 *   contradicts -> contradicts    (direct match)
 *   duplicate   -> null           (duplication is governed by identity/dedup,
 *                                  not by edges — recording it would add noise)
 *   new         -> null           (no analyzed overlap; nothing to relate)
 *
 * Cross-session EVOLUTION semantics (reinforcement/extension/contextualization/
 * refinement) stay in Phase 13's event model (validated/extended/adapted) and
 * are deliberately NOT turned into same-instant relationship edges.
 */
export const RELATIONSHIP_RECORDING_MAP: Record<RecommendationKind, 'related_to' | 'references' | 'contradicts' | null> = {
  new: null,
  related: 'related_to',
  extends: 'references',
  duplicate: null,
  contradicts: 'contradicts',
};

export function recordableRelationshipType(kind: string): 'related_to' | 'references' | 'contradicts' | null {
  return RELATIONSHIP_RECORDING_MAP[(kind as RecommendationKind)] ?? null;
}

/**
 * True when recording the given canonical relationship type mutates Memory
 * lifecycle state. Phase 8 suggestions never produce such a type today; this
 * guard exists so any future suggestion path surfaces the lifecycle warning
 * before the human confirms.
 */
export function relationshipChangesLifecycle(type: string): boolean {
  return type === 'supersedes';
}

export const SUPERSEDENCE_WARNING =
  "Recording this relationship will change the predecessor's lifecycle state (it becomes superseded). Continue?";

/** Composes the auditable note carried by the canonical relationship row. */
export function composeRelationshipNote(entry: {
  relationship: string;
  why?: string;
  evidence?: string[];
}): string {
  const parts: string[] = [];
  parts.push(`recorded by human decision; AI suggestion: ${entry.relationship}`);
  if (entry.why !== undefined && entry.why.trim().length > 0) parts.push(entry.why.trim());
  if (entry.evidence !== undefined && entry.evidence.length > 0) {
    parts.push(`evidence: ${entry.evidence.join('; ')}`);
  }
  const composed = parts.join(' — ');
  // The relationship note column is bounded at 500 chars server-side.
  return composed.length > 500 ? `${composed.slice(0, 497)}…` : composed;
}

export interface TopicReviewDraft {
  proposal: MemoryProposal;
  whyDiscussed?: string;
  whyNeeded?: string;
  whyImportant?: string;
}

/** Builds one stable proposal per topic candidate. */
export function composeTopicProposal(
  candidate: TopicCandidateView,
  context: { sessionId: string; projectId: string | null },
  generateId: () => string,
): TopicReviewDraft {
  const topicType = candidate.artifact?.knowledge.topicType;
  const memoryTypeByTopic: Record<string, string> = {
    decision: 'decision',
    requirement: 'requirement',
    problem: 'problem',
    investigation: 'root_cause',
    lesson: 'lesson',
    unresolved: 'unresolved_work',
    validation: 'solution',
  };
  const whyLines = [
    candidate.whyDiscussed ? `Why discussed: ${candidate.whyDiscussed}` : undefined,
    candidate.whyNeeded ? `Why needed: ${candidate.whyNeeded}` : undefined,
    candidate.whyImportant ? `Why important: ${candidate.whyImportant}` : undefined,
  ].filter((line): line is string => line !== undefined);

  return {
    whyDiscussed: candidate.whyDiscussed,
    whyNeeded: candidate.whyNeeded,
    whyImportant: candidate.whyImportant,
    proposal: {
      id: generateId(),
      type: topicType !== undefined ? (memoryTypeByTopic[topicType] ?? 'technical_knowledge') : 'technical_knowledge',
      scope: context.projectId === null ? 'global' : 'project',
      projectId: context.projectId,
      featureIds: [],
      title: candidate.title,
      content: candidate.document !== undefined && candidate.document.trim().length > 0
        ? candidate.document
        : [candidate.summary, ...whyLines].join('\n\n'),
      summary: candidate.summary,
      importance: 'medium',
      confidence:
        typeof candidate.confidence === 'number' ? candidate.confidence : 0.5,
      status: 'active',
      origin: 'ai_extraction',
      tags: [],
      sources: candidate.supportingRecordIds.map((recordId) => ({
        id: generateId(),
        kind: 'raw_record' as const,
        role: 'primary' as const,
        sessionId: context.sessionId,
        recordId,
      })),
      createdAt: new Date().toISOString(),
      updatedAt: new Date().toISOString(),
      ...(candidate.firstSupportingRecordAt
        ? { knowledgeEffectiveAt: candidate.firstSupportingRecordAt }
        : {}),
    },
  };
}
