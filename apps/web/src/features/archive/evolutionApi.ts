/** Phase 13 cross-session knowledge evolution transport types. */

export type KnowledgeEvolutionEventTypeView =
  | 'introduced' | 'reused' | 'extended' | 'adapted'
  | 'validated' | 'contradicted' | 'superseded' | 'deprecated';

export type KnowledgeEvolutionStatusView = 'observed' | 'inferred' | 'unknown' | 'conflict';

export type KnowledgeEvolutionSignalView =
  | 'retrieved' | 'delivered' | 'applicable' | 'reused' | 'validated' | 'governance';

export interface KnowledgeEvolutionEvidenceView {
  kind: 'source_record' | 'reuse_feedback' | 'memory_decision' | 'memory_relationship' | 'lifecycle_status';
  sessionId: string;
  topicId?: string;
  sourceRecordIds: string[];
  relatedMemoryId?: string;
  actor?: string;
  occurredAt?: string;
  detail: string;
}

export interface KnowledgeEvolutionOriginView {
  memoryId: string;
  sessionId: string | null;
  topicId: string | null;
  sourceRecordIds: string[];
  occurredAt: string | null;
  resolution: 'resolved' | 'partial' | 'unknown';
  detail: string;
}

export interface KnowledgeEvolutionEventView {
  evolutionId: string;
  eventType: KnowledgeEvolutionEventTypeView;
  status: KnowledgeEvolutionStatusView;
  signal: KnowledgeEvolutionSignalView;
  sourceMemoryId: string;
  originSessionId: string | null;
  originTopicId: string | null;
  targetMemoryId: string | null;
  targetSessionId: string;
  targetTopicId: string | null;
  observedAt: string | null;
  evidence: KnowledgeEvolutionEvidenceView[];
  explanation: string;
  confidence?: number;
}

export interface KnowledgeEvolutionRejectionView {
  stage: 'schema' | 'evidence' | 'chronology' | 'boundary';
  rule: string;
  detail: string;
  source?: string;
}

export interface KnowledgeEvolutionResultView {
  status: 'available' | 'partial' | 'unavailable' | 'failed';
  memoryId: string;
  origin: KnowledgeEvolutionOriginView;
  events: KnowledgeEvolutionEventView[];
  rejected: KnowledgeEvolutionRejectionView[];
  analysis: {
    laterSessionsExamined: number;
    candidatesAnalysed: number;
    candidatesSkipped: number;
    limit: number;
  };
  reason?: 'no-origin' | 'no-evidence' | 'not-configured';
  /** Application-rendered Markdown. Never provider-authored. */
  markdown?: string;
  meta: { provider: string; model?: string; promptVersion: string; durationMs: number };
}
