/** Session understanding transport and review types. */
import { apiFetch } from '@/lib/apiBase';

export type TopicEpistemicStatusView = 'fact' | 'inference' | 'unknown';

export interface TopicKnowledgeClaimView {
  claimId: string;
  statement: string;
  epistemicStatus: TopicEpistemicStatusView;
  evidenceRecordIds: string[];
}

export interface TopicKnowledgeView {
  topicType: string;
  intent: TopicKnowledgeClaimView;
  context: TopicKnowledgeClaimView[];
  problem?: TopicKnowledgeClaimView;
  rootCause?: TopicKnowledgeClaimView;
  requirements: TopicKnowledgeClaimView[];
  constraints: TopicKnowledgeClaimView[];
  investigation: TopicKnowledgeClaimView[];
  findings: TopicKnowledgeClaimView[];
  optionsConsidered: Array<{
    optionId: string;
    description: string;
    disposition: 'selected' | 'rejected' | 'undecided';
    rationale?: string;
    evidenceRecordIds: string[];
  }>;
  decisions: Array<{
    decisionId: string;
    statement: string;
    epistemicStatus: TopicEpistemicStatusView;
    rationale?: string;
    alternatives?: string[];
    unresolvedConsequences?: string[];
    evidenceRecordIds: string[];
  }>;
  implementation: TopicKnowledgeClaimView[];
  validation: TopicKnowledgeClaimView[];
  outcomes: Array<{
    outcomeId: string;
    statement: string;
    state: 'planned' | 'in_progress' | 'completed' | 'verified' | 'unresolved' | 'deferred';
    epistemicStatus: TopicEpistemicStatusView;
    evidenceRecordIds: string[];
  }>;
  lessons: TopicKnowledgeClaimView[];
  reusableKnowledge: TopicKnowledgeClaimView[];
  unresolved: TopicKnowledgeClaimView[];
}

export interface TopicKnowledgeArtifactView {
  artifactId: string;
  topicId: string;
  sessionId: string;
  title: string;
  summary: string;
  knowledge: TopicKnowledgeView;
  markdown: string;
  knowledgeHash: string;
  sourceRecordIds: string[];
  sources: Array<{
    recordId: string;
    sequence: number;
    author: 'human' | 'agent';
    occurredAt: string;
  }>;
  sourceFingerprint: string;
  documentHash: string;
  coverage: {
    claimCount: number;
    factCount: number;
    inferenceCount: number;
    unknownCount: number;
    evidenceRecordCount: number;
  };
  artifactVersion: number;
  generator: { provider: string; model?: string; promptVersion: string };
  createdAt: string;
  status: 'available' | 'partial';
}

export interface TopicCandidateView {
  id: string;
  sessionId: string;
  title: string;
  summary: string;
  whyDiscussed?: string;
  whyNeeded?: string;
  whyImportant?: string;
  document?: string;
  artifact?: TopicKnowledgeArtifactView;
  confidence?: number;
  supportingRecordIds: string[];

  sourceSequenceRange: { first: number; last: number };
  firstSupportingRecordAt: string;
  lastSupportingRecordAt: string;
  status: 'valid' | 'rejected';
  rejections: Array<{ stage: 'schema' | 'provenance' | 'budget'; rule: string; detail: string }>;
  /** Advisory qualification result; the human decision remains authoritative. */
  qualification?: QualificationView;
  relationship?: RelationshipView;
}

export interface QualificationView {
  candidateId: string;
  decision: 'new_memory_candidate' | 'not_memory_worthy' | 'possible_existing_knowledge';
  why?: string;
  reusableKnowledge: string[];
  evidence: string[];
  relatedMemoryIds: string[];
  confidence?: number;
}

export interface RelationshipView {
  candidateId: string;
  why?: string;
  relationships: Array<{
    relatedMemoryId: string;
    relationship: 'new' | 'related' | 'extends' | 'duplicate' | 'contradicts';
    why?: string;
    evidence: string[];
    confidence?: number;
  }>;
  confidence?: number;
}

export interface SessionEvidenceRefView {
  topicIds: string[];
  sourceRecordIds: string[];
}

/** Session claims share the Phase 11 epistemic vocabulary. */
export type SessionEpistemicStatusView = 'fact' | 'inference' | 'unknown';

export interface SessionClaimView {
  claimId: string;
  statement: string;
  epistemicStatus: SessionEpistemicStatusView;
  evidence: SessionEvidenceRefView[];
  confidence?: number;
}

export interface SessionTopicRelationshipView {
  relationshipId: string;
  fromTopicId: string;
  toTopicId: string;
  type: string;
  statement: string;
  epistemicStatus: SessionEpistemicStatusView;
  evidence: SessionEvidenceRefView[];
}

export interface SessionDecisionView {
  decisionId: string;
  statement: string;
  epistemicStatus: SessionEpistemicStatusView;
  context?: string;
  reason?: string;
  affectedTopicIds: string[];
  alternatives: string[];
  unresolvedConsequences: string[];
  evidence: SessionEvidenceRefView[];
  confidence?: number;
}

export interface SessionProblemView {
  problemId: string;
  statement: string;
  status: 'open' | 'resolved' | 'unresolved';
  observedBehavior?: string;
  rootCause?: SessionClaimView;
  impact?: string;
  resolution?: string;
  evidence: SessionEvidenceRefView[];
}

export interface SessionOutcomeView {
  outcomeId: string;
  status: 'planned' | 'in_progress' | 'completed' | 'verified' | 'unresolved' | 'deferred';
  statement: string;
  epistemicStatus: SessionEpistemicStatusView;
  evidence: SessionEvidenceRefView[];
}

export interface SessionContradictionView {
  contradictionId: string;
  statements: Array<{ statement: string; evidence: SessionEvidenceRefView[] }>;
  affectedTopicIds: string[];
  sourceRecordIds: string[];
  status: 'unresolved' | 'resolved';
  resolution?: string;
}

export interface SessionTopicReferenceView {
  candidateId: string;
  topicId: string;
  artifactId: string;
  artifactVersion: number;
  title: string;
  summary: string;
  sourceRecordIds: string[];
  sourceFingerprint: string;
  documentHash: string;
  knowledgeHash: string;
}

export interface SessionKnowledgeStructureView {
  executiveSummary: string;
  sessionIntent: {
    category: string;
    statement: string;
    epistemicStatus: SessionEpistemicStatusView;
    confidence?: number;
  };
  context: Record<string, string>;
  topics: SessionTopicReferenceView[];
  topicRelationships: SessionTopicRelationshipView[];
  majorFindings: SessionClaimView[];
  businessRules: SessionClaimView[];
  decisions: SessionDecisionView[];
  problems: SessionProblemView[];
  outcomes: SessionOutcomeView[];
  dependencies: SessionClaimView[];
  constraints: SessionClaimView[];
  contradictions: SessionContradictionView[];
  openQuestions: SessionClaimView[];
  validationEvidence: SessionClaimView[];
  reusableKnowledge: SessionClaimView[];
}

export interface SessionKnowledgeArtifactView {
  artifactId: string;
  sessionId: string;
  title: string;
  structure: SessionKnowledgeStructureView;
  markdown: string;
  status: 'available' | 'partial';
  coverage: SessionSynthesisCoverageView;
  provenance: {
    sessionId: string;
    contributingTopicIds: string[];
    contributingArtifactIds: string[];
    sourceRecordIds: string[];
    topicArtifactVersions: Array<{
      topicId: string;
      artifactId: string;
      artifactVersion: number;
      sourceFingerprint: string;
      documentHash: string;
      knowledgeHash: string;
    }>;
    sourceFingerprint: string;
    documentHash: string;
  };
  artifactVersion: number;
  generator: { provider: string; model?: string; promptVersion: string };
  createdAt: string;
  updatedAt: string;
}

export interface SessionSynthesisCoverageView {
  topicCount: number;
  artifactCount: number;
  includedCount: number;
  missingCount: number;
  missingCandidateIds: string[];
  omittedCount: number;
  omittedCandidateIds: string[];
  reason?: 'no-topic-artifacts' | 'input_budget_exceeded' | 'provider_coverage_gap';
}

export interface SessionSynthesisView {
  status: 'available' | 'partial' | 'unavailable' | 'failed' | 'skipped';
  coverage: SessionSynthesisCoverageView;
  artifact?: SessionKnowledgeArtifactView;
  reason?: 'no-topic-artifacts' | 'not-configured';
  error?: { kind: string; message: string; retryable: boolean };
  meta: { provider: string; model?: string; promptVersion: string; durationMs: number };
}

export type UnderstandingFailureKind =
  | 'timeout'
  | 'unavailable'
  | 'rate_limit'
  | 'malformed_response'
  | 'budget_exceeded';

export interface UnderstandSessionResult {
  sessionId: string;
  status: 'success' | 'empty' | 'failed';
  /** Always present in the API response; empty when no candidates were found. */
  topics: TopicCandidateView[];
  reason?: 'no-semantic-records';
  error?: { kind: UnderstandingFailureKind; message: string; retryable: boolean };
  curatedRecordCount?: number;
  excludedRecordCount?: number;
  meta?: { provider: string; model?: string; promptVersion: string; durationMs: number };
  qualification?: 'evaluated' | 'unavailable' | 'skipped';
  relationship?: 'evaluated' | 'unavailable' | 'skipped';
  sessionSynthesis?: SessionSynthesisView;
  /** Present only on task-range runs: the covered slice plus finalized size. */
  range?: { seqFirst: number; seqLastExclusive: number; sessionRecordCount: number };
}

export async function understandSessionApi(sessionId: string): Promise<UnderstandSessionResult> {
  return apiFetch<UnderstandSessionResult>(`/api/sessions/${sessionId}/understand`, {
    method: 'POST',
    body: JSON.stringify({}),
  });
}

/**
 * Task-range understanding for a finalized record slice. Same transient
 * review contract as understandSessionApi; out-of-range records are never
 * sent. Rejected client-side for malformed bounds; the server revalidates
 * against finalized records.
 */
export async function understandSessionRangeApi(
  sessionId: string,
  seqFirst: number,
  seqLastExclusive: number,
): Promise<UnderstandSessionResult> {
  return apiFetch<UnderstandSessionResult>(`/api/sessions/${sessionId}/understand-range`, {
    method: 'POST',
    body: JSON.stringify({ seqFirst, seqLastExclusive }),
  });
}

export const UNDERSTANDING_FAILURE_FALLBACK = {
  title: 'The understanding provider returned an unrecognized failure state.',
  retryHint: false,
} as const;

export const UNDERSTANDING_FAILURE_COPY: Record<
  UnderstandingFailureKind,
  { title: string; retryHint: boolean }
> = {
  timeout: {
    title: 'The understanding provider took too long to respond.',
    retryHint: true,
  },
  unavailable: {
    title: 'The understanding provider is temporarily unavailable.',
    retryHint: true,
  },
  rate_limit: {
    title: 'The understanding provider is rate limited. Try again shortly.',
    retryHint: true,
  },
  malformed_response: {
    title: 'The provider returned an unreadable response. Nothing was stored.',
    retryHint: false,
  },
  budget_exceeded: {
    title: 'This session exceeds the supported understanding budget.',
    retryHint: false,
  },
};
