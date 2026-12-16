import type { IsoTimestamp, MemoryId, RelationshipId } from '../shared/identifiers';
import type { Confidence } from '../memory/memory';

/** Canonical relationship taxonomy. */
export const RELATIONSHIP_TYPES = [
  'part_of',
  'related_to',
  'depends_on',
  'caused_by',
  'solved_by',
  'supersedes',
  'contradicts',
  'similar_to',
  'references',
  'continued_from',
] as const;
export type RelationshipType = (typeof RELATIONSHIP_TYPES)[number];

export interface RelationshipMeta {
  meaning: string;
  /** True when source->target and target->source carry identical semantics. */
  symmetric: boolean;
  /** Reverse traversal label for directional types; null when symmetric. */
  reverseLabel: string | null;
}

export const RELATIONSHIP_META: Record<RelationshipType, RelationshipMeta> = {
  part_of: {
    meaning: 'A memory is a component or detail of a broader memory.',
    symmetric: false,
    reverseLabel: 'has_part',
  },
  related_to: {
    meaning: 'Weak, unqualified association.',
    symmetric: true,
    reverseLabel: null,
  },
  depends_on: {
    meaning: 'A requires or builds upon B in order to work or hold.',
    symmetric: false,
    reverseLabel: 'required_by',
  },
  caused_by: {
    meaning: 'A happened or exists because of B (problems, risks, outcomes).',
    symmetric: false,
    reverseLabel: 'causes / led_to',
  },
  solved_by: {
    meaning: 'Problem A was resolved by solution/decision B.',
    symmetric: false,
    reverseLabel: 'solves',
  },
  supersedes: {
    meaning: 'A replaces B as the current truth. Direction: newer -> older.',
    symmetric: false,
    reverseLabel: 'superseded_by',
  },
  contradicts: {
    meaning: 'A and B cannot both be currently true.',
    symmetric: true,
    reverseLabel: null,
  },
  similar_to: {
    meaning:
      'A and B share patterns, purpose, or subject matter — the primary cross-project reuse signal.',
    symmetric: true,
    reverseLabel: null,
  },
  references: {
    meaning: 'A cites, documents, or elaborates on B.',
    symmetric: false,
    reverseLabel: 'referenced_by',
  },
  continued_from: {
    meaning: 'A carries forward open work first recorded in B.',
    symmetric: false,
    reverseLabel: 'continued_in',
  },
};

/** Who asserted this relationship. Governs trust and review behavior. */
export const RELATIONSHIP_ORIGINS = ['human', 'ai_suggested', 'system'] as const;
export type RelationshipOrigin = (typeof RELATIONSHIP_ORIGINS)[number];

/** Typed relationship with assertion provenance. */
export interface MemoryRelationship {
  id: RelationshipId;
  type: RelationshipType;

  /** For symmetric types, source/target order is storage detail, not semantics. */
  sourceMemoryId: MemoryId;
  targetMemoryId: MemoryId;

  origin: RelationshipOrigin;
  /** 0..1. Human-asserted relationships default to 1. */
  confidence: Confidence;

  createdAt: IsoTimestamp;
  note?: string;
}

/**
 * Minimum confidence for an AI-suggested relationship to influence default
 * retrieval. Below this threshold the relationship is stored but flagged for
 * review and excluded from default retrieval expansion.
 */
export const AI_RELATIONSHIP_RETRIEVAL_THRESHOLD = 0.6;

export function influencesDefaultRetrieval(relationship: MemoryRelationship): boolean {
  if (relationship.origin === 'human' || relationship.origin === 'system') return true;
  return relationship.confidence >= AI_RELATIONSHIP_RETRIEVAL_THRESHOLD;
}
