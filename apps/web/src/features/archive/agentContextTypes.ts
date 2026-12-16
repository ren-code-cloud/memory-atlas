/** Phase 14 agent context intelligence view types. */

export type ContextCurrencyView =
  | 'current' | 'historical' | 'superseded' | 'deprecated' | 'conflicted' | 'uncertain';

export type ContextSelectionReasonView =
  | 'semantic_match' | 'lexical_match' | 'project_match' | 'explicit_filter'
  | 'applicability' | 'evolution_relevance' | 'relationship' | 'tag_match'
  | 'type_relevance' | 'historical_only';

export interface ContextSelectionSignalView {
  reason: ContextSelectionReasonView;
  detail: string;
}

export interface ContextEvolutionSummaryView {
  signals: Array<'reused' | 'validated' | 'adapted' | 'contradicted' | 'superseded' | 'deprecated' | 'delivered'>;
  introducedAt?: string;
  originSessionId?: string;
  lastEventAt?: string;
  conflicts: string[];
  /** Disagreement evidence whose chronology could not be established. */
  unresolvedConflicts?: number;
  eventCount: number;
  unavailable?: boolean;
}

export interface ContextRelationshipSummaryView {
  relatedMemoryId: string;
  type: string;
  kind: 'phase8_similarity' | 'phase13_evolution';
  detail: string;
}

export interface AgentContextItemView {
  rank: number;
  memoryId: string;
  type: string;
  title: string;
  summary: string;
  content: string;
  tags: string[];
  similarity: number;
  currentness?: ContextCurrencyView;
  evolution?: ContextEvolutionSummaryView;
  relationships?: ContextRelationshipSummaryView[];
  whyIncluded?: ContextSelectionSignalView[];
  requestUnderstanding?: { taskType: string; technologies: string[]; confidence: number };
  applicability?: {
    status: string;
    whyRelevant?: string;
    matches: string[];
    differences: string[];
    constraints: string[];
    conflicts: string[];
    reusableKnowledge: string[];
  };
  provenance: {
    sources: Array<{ kind: string; role: string; sessionId?: string; recordId?: string; externalRef?: string }>;
    retrievedVia: { provider: string; model: string };
  };
}
