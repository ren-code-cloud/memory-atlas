/** Application contracts for storage, providers, retrieval, and governance. */
import type {
  Feature,
  Memory,
  MemoryRelationship,
  MemorySource,
  Project,
  ProjectId,
  RawRecord,
  RelationshipOrigin,
  Session,
  SessionId,
} from '../../../src/domain';

// Provider-independent extraction contract; infrastructure adapters own SDK details.

export interface ExtractionRequestContext {
  session: Session;
  records: RawRecord[];
  /** Prompt template version, owned by the application. */
  instructionVersion: string;
}

/** Untrusted structured payload as returned by a provider. Shape unknown yet. */
export type RawExtractionProposal = Record<string, unknown>;

export interface ExtractionRunMeta {
  provider: string;
  model: string;
  promptVersion: string;
  durationMs: number;
  tokenUsage?: { input: number; output: number };
}

export interface ExtractionResult {
  proposals: RawExtractionProposal[];
  meta: ExtractionRunMeta;
}

export interface LLMExtractionPort {
  /** Extract memory proposals from one understood session's evidence. */
  extractMemories(request: ExtractionRequestContext): Promise<ExtractionResult>;
}

export interface ProjectRepository {
  create(project: Project): Promise<void>;
  getById(id: ProjectId): Promise<Project | null>;
  list(): Promise<Project[]>;
}

export interface FeatureRepository {
  create(feature: Feature): Promise<void>;
  listByProject(projectId: ProjectId): Promise<Feature[]>;
}

export interface SessionRepository {
  create(session: Session): Promise<void>;
  /** Creates a session and all records in one transaction. */
  createWithRecords(session: Session, records: RawRecord[]): Promise<void>;
  /** Advances the understanding pipeline: pending -> understood | failed. */
  setUnderstandingStatus(id: SessionId, status: 'understood' | 'failed', summary?: string): Promise<void>;
  getById(id: SessionId): Promise<Session | null>;
  listByProject(projectId: ProjectId | null): Promise<Session[]>;
  /** Newest-first capture listing for the archive view. */
  listRecent(limit: number): Promise<Session[]>;
}

export interface RawRecordRepository {
  createMany(records: RawRecord[]): Promise<void>;
  listBySession(sessionId: SessionId): Promise<RawRecord[]>;
}

export interface MemoryRepository {
  /**
   * Persists the whole Memory aggregate (memory + sources + tags + feature
   * links) atomically.
   */
  save(memory: Memory): Promise<void>;
  /** Atomically persists an approved Memory and its decision audit row. */
  saveWithDecision?(memory: Memory, decision: MemoryDecisionRecord): Promise<MemoryDecisionRecord>;
  /** Reconstructs the full aggregate, or null when unknown. */
  getById(id: string): Promise<Memory | null>;
  /** Batched full-aggregate hydration in the requested order, with duplicates collapsed. */
  getByIds(ids: string[]): Promise<Memory[]>;
  listByProject(projectId: ProjectId | null): Promise<Memory[]>;
  /** Full aggregates carrying a normalized tag. */
  listByTag(normalizedTag: string): Promise<Memory[]>;
  /** Full aggregates citing the session as record evidence (read-only). */
  listBySession(sessionId: string): Promise<Memory[]>;
  setLifecycleStatus(id: string, status: Memory['status']): Promise<void>;
  /** Embedding-independent lexical candidate generation with filters applied before ordering and limit. */
  searchLexical(
    query: LexicalSearchQuery,
    filter: EmbeddingSearchFilter,
    limit: number,
  ): Promise<LexicalSearchHit[]>;
}

/** Normalized lexical query built by the application layer. */
export interface LexicalSearchQuery {
  /** Trimmed raw query text; used for exact/partial title comparison. */
  phrase: string;
  /** Lowercased alphanumeric tokens, length > 1, in first-occurrence order. */
  tokens: string[];
}

/**
 * Scored lexical hit. Score tiers (mutually exclusive at the top):
 *   40  exact title match (case/space-normalized equality)
 *   20  full phrase found inside the title
 *   +6  per token present in the title
 *   +4  per token contained in any tag name
 *   +2  per token present in the summary
 */
export interface LexicalSearchHit {
  memoryId: string;
  score: number;
  exactTitle: boolean;
}

export interface RelationshipRepository {
  create(relationship: MemoryRelationship): Promise<void>;
  listForMemory(memoryId: string): Promise<{ outgoing: MemoryRelationship[]; incoming: MemoryRelationship[] }>;
  listAll(): Promise<MemoryRelationship[]>;
}

/** Transactional supersedence contract for edge insertion and predecessor status change. */
export interface SupersedenceOperations {
  /**
   * Atomically records a `supersedes` relationship and transitions the
   * predecessor to `superseded`. Rejects (no partial writes) when the
   * predecessor is not currently `active`.
   */
  applySupersedence(relationship: MemoryRelationship, predecessorMemoryId: string): Promise<void>;
}

export interface MemoryAtlasStore {
  projects: ProjectRepository;
  features: FeatureRepository;
  sessions: SessionRepository;
  rawRecords: RawRecordRepository;
  memories: MemoryRepository;
  relationships: RelationshipRepository;
  supersedence: SupersedenceOperations;
}

// Provider-independent embedding contract; vectors remain derived data.

export interface EmbeddingRequest {
  /** Pre-built deterministic texts (buildMemoryEmbeddingText output or query). */
  inputs: string[];
}

export interface EmbeddingRunMeta {
  provider: string;
  model: string;
  dimensions: number;
  durationMs: number;
  /** True when every returned vector is unit-length (adapter guarantees). */
  normalized: boolean;
}

export interface EmbeddingResult {
  /** Aligned 1:1 with request.inputs — exactly one vector per input or throw. */
  vectors: number[][];
  meta: EmbeddingRunMeta;
}

export interface EmbeddingPort {
  /** Static identity of this representation (idempotency anchor partner). */
  readonly identity: { provider: string; model: string };
  /**
   * Embeds a batch. Implementations SHOULD send inputs as one provider batch,
   * MUST enforce a timeout, MUST normalize failures to EmbeddingProviderError,
   * and MUST return exactly one vector per input — never partial alignment.
   * No retry policy lives inside adapters; retries are an application decision.
   */
  embed(request: EmbeddingRequest): Promise<EmbeddingResult>;
}

/** One stored memory embedding (identity anchor: memory_id + provider + model). */
export interface MemoryEmbeddingRecord {
  memoryId: string;
  provider: string;
  model: string;
  dimensions: number;
  vector: number[];
  /** sha256(model + '\n' + embeddingText) of the exact deterministic input. */
  inputHash: string;
  embeddedAt: string;
}

export interface EmbeddingSearchFilter {
  /** Default is ['active']; explicit opt-in for superseded/invalidated/archived. */
  statuses: Memory['status'][];
  /** Absent = any project; null = global memories only. */
  projectId?: ProjectId | null;
  scope?: Memory['scope'];
  type?: Memory['type'];
  /** Normalized before use (normalizeTag contract). */
  tag?: string;
  /**
   * Corpus eligibility: 'canonical' (production default), 'fixture' (test
   * tooling), or 'all' (explicit override).
   */
  corpus?: 'canonical' | 'fixture' | 'all';
}

/**
 * Ranked hit from vector search. similarity = 1 − cosine distance ∈ [−1..1].
 * It is NOT confidence, NOT probability — purely geometric relatedness.
 */
export interface EmbeddingSearchHit {
  memoryId: string;
  similarity: number;
  provider: string;
  model: string;
}

export interface MemoryEmbeddingRepository {
  /**
   * Idempotent persist: refreshes vector/inputHash/embeddedAt when the
   * identity (memory_id, provider, model) already exists.
   */
  upsert(record: MemoryEmbeddingRecord): Promise<void>;
  /** Identity/idempotency lookup (input_hash staleness decisions). */
  findByIdentity(memoryId: string, provider: string, model: string): Promise<MemoryEmbeddingRecord | null>;
  /**
   * SQL pushdown: JOIN memories, WHERE lifecycle+metadata filters BEFORE
   * ORDER BY similarity and LIMIT — filtered limits, never filter-after-limit.
   */
  searchSimilar(
    vector: number[],
    filter: EmbeddingSearchFilter,
    limit: number,
    providerModel: { provider: string; model: string },
  ): Promise<EmbeddingSearchHit[]>;
  /** Count of embeddings stored for one (provider, model) representation. */
  getStats(providerModel: { provider: string; model: string }): Promise<{ embeddedMemories: number }>;
  /** Memories lacking an embedding for this provider/model (backfill input). */
  listMemoriesMissingEmbedding(
    providerModel: { provider: string; model: string },
    limit: number,
  ): Promise<string[]>;
  /** All Memory ids for stale-input backfill. */
  listAllMemoryIds(limit: number): Promise<string[]>;
}

// Bounded, read-only context-compilation contracts.

/**
 * Compilation request. Retrieval options and compilation options are separate,
 * every dimension is bounded. Deliberately NO statuses field: the compiler
 * pins retrieval to ['active'] internally — current truth only. Historical
 * context requires its own future design gate.
 */
export interface ContextRequest {
  /** REQUIRED. 1..512 chars after trim (same contract as retrieval). */
  query: string;
  // --- Retrieval options (forwarded verbatim to the source) ---
  projectId?: ProjectId | null;   // absent = any; null = global-only
  scope?: Memory['scope'];
  type?: Memory['type'];
  tag?: string;                    // normalized downstream via normalizeTag
  /**
   * Corpus eligibility forwarded to retrieval. Production callers default to
   * 'canonical' at the HTTP boundary; test tooling may opt into 'fixture' or
   * 'all'. Absent leaves the corpus clause unset.
   */
  corpus?: 'canonical' | 'fixture' | 'all';
  /** Retrieval cap. Default 20, max MAX_SEARCH_LIMIT (50). */
  limit?: number;
  // --- Compilation options ---
  /**
   * PHASE 14: opt in to retrieving historical (superseded/invalidated/
   * archived) knowledge. OFF by default so existing retrieval behaviour is
   * unchanged; when enabled such items are delivered labelled as historical or
   * superseded, never as current guidance.
   */
  includeHistorical?: boolean;
  /** Skip model-based applicability annotation on latency-sensitive delivery paths. */
  includeApplicability?: boolean;
  /** Cap on Phase 14 enrichment work per compile. Default 5. */
  maxEnriched?: number;
  /** Character budget of the final rendered artifact. Default 4000, max 24000. */
  budgetChars?: number;
  /** Maximum included memories. Default 8, max 25. */
  maxMemories?: number;
}

/** Provenance pointer copied from MemorySource — references only, no content. */
export interface ContextSourcePointer {
  kind: MemorySource['kind'];
  role: MemorySource['role'];
  sessionId?: string;
  recordId?: string;
  externalRef?: string;
}

/** One selected memory in final order. rank is the 1-based context position. */
export interface CompiledContextItem {
  rank: number;
  memoryId: string;
  type: Memory['type'];
  title: string;
  summary: string;
  /** The full approved knowledge statement, rendered verbatim. */
  content: string;
  tags: string[];
  origin: Memory['origin'];
  scope: Memory['scope'];
  projectId: string | null;
  /** Human-readable project name for agents explaining cross-project reuse. */
  projectName?: string;
  /** similarity = 1 − cosine distance. Descriptive only — NOT confidence. */
  similarity: number;
  provenance: {
    sources: ContextSourcePointer[];
    retrievedVia: { provider: string; model: string };
  };
  /**
   * Applicability analysis for this item, present only when the source
   * succeeded. Derived analysis - never instructions or a source of truth.
   */
  applicability?: ApplicabilityEvaluation;
  // --- Phase 14 agent-intelligence enrichment (all optional & derived) -------
  /** How this item is CURRENTLY presented. Never a lifecycle mutation. */
  currentness?: ContextCurrencyState;
  /** Bounded Phase 13 history. Absent when evolution was unavailable. */
  evolution?: ContextEvolutionSummary;
  /** Bounded Phase 8 relationships, kept separate from temporal evolution. */
  relationships?: ContextRelationshipSummary[];
  /** Real pipeline signals explaining inclusion; never invented. */
  whyIncluded?: ContextSelectionSignal[];
  /** Advisory request understanding that produced this compile. */
  requestUnderstanding?: {
    taskType: AgentTaskType;
    technologies: string[];
    confidence: number;
  };
  /** PHASE 15: bounded graph intelligence for this Memory. */
  graph?: ContextGraphSummary;
}

/** Closed omission taxonomy — exhaustive by construction (TS switch-checked). */
export type ContextOmissionReason = 'ineligible' | 'duplicate' | 'budget' | 'max_items';

export interface OmittedContextItem {
  memoryId: string;
  stage: ContextOmissionReason;
  detail: string;
}

export interface ContextPackageMeta {
  requestedBudgetChars: number;
  /** Invariant: === rendered.length and <= requestedBudgetChars. */
  usedChars: number;
  selectedCount: number;
  retrievedCount: number;
  omittedCount: number;
  /** Optional applicability outcome for the package. */
  applicability?: 'evaluated' | 'unavailable' | 'skipped';
  /** Real embedding identity used to retrieve the candidates, when provided. */
  retrievalProvider?: { provider: string; model: string };
  /** Real applicability identity used to compare candidates, when successful. */
  applicabilityProvider?: string;
}

/**
 * Deterministic compilation result. Contains NO wall-clock data (no
 * timestamps/durations): identical request + identical stored state yield
 * byte-identical output. `rendered` is the ONLY field intended for future
 * agent injection; everything else is structured caller/test metadata.
 */
export interface ContextPackage {
  query: string;
  items: CompiledContextItem[];
  omitted: OmittedContextItem[];
  rendered: string;
  meta: ContextPackageMeta;
}

/**
 * Narrow seam between the compiler and retrieval. Test stubs implement the
 * same shape without a runtime adapter dependency.
 */
import type { MemorySearchOutcome, MemorySearchRequest } from './services/memoryRetrievalService';

export interface ContextMemorySource {
  search(request: MemorySearchRequest): Promise<MemorySearchOutcome>;
}

// Application-layer session-understanding contracts. Provider payloads are
// untrusted and every proposed record is checked against curated evidence.

/** One semantic evidence record inside a curated transcript. */
export interface CuratedSessionRecord {
  /** Original RawRecord id — provenance anchor, preserved verbatim. */
  id: string;
  /** Original stored sequence — ordering authority, never re-sorted. */
  sequence: number;
  author: 'human' | 'agent';
  /** Verbatim record content. */
  content: string;
  /** Original occurrence timestamp. */
  occurredAt: string;
}

/**
 * Deterministic application-layer input for session understanding:
 * metadata-free, order-preserving, provenance-carrying. Produced ONLY by the
 * curator; providers must treat it as read-only evidence.
 */
export interface CuratedSession {
  sessionId: string;
  /** Session title (context header, derived from stored data). */
  title: string;
  startedAt: string;
  /**
   * Server-derived canonical project UUID, when the session has one.
   * Trusted scope metadata only: never authorization, evidence, or a
   * retrieval instruction. Omitted only for pre-propagation callers.
   */
  projectId?: ProjectId | null;
  /** Semantic records in STORED sequence order (metadata excluded). */
  records: CuratedSessionRecord[];
  /** Records excluded by curation policy, with reasons (auditability). */
  excluded: Array<{ recordId: string; reason: 'non-semantic' }>;
  /** Total curated content characters — budget transparency. */
  totalContentChars: number;
}

export const TOPIC_TYPES = [
  'investigation', 'problem', 'decision', 'requirement', 'implementation',
  'architecture', 'validation', 'lesson', 'unresolved', 'other',
] as const;
export type TopicType = (typeof TOPIC_TYPES)[number];

export const TOPIC_EPISTEMIC_STATUSES = ['fact', 'inference', 'unknown'] as const;
export type TopicEpistemicStatus = (typeof TOPIC_EPISTEMIC_STATUSES)[number];

export const TOPIC_OPTION_DISPOSITIONS = ['selected', 'rejected', 'undecided'] as const;
export type TopicOptionDisposition = (typeof TOPIC_OPTION_DISPOSITIONS)[number];

export const TOPIC_OUTCOME_STATES = [
  'planned', 'in_progress', 'completed', 'verified', 'unresolved', 'deferred',
] as const;
export type TopicOutcomeState = (typeof TOPIC_OUTCOME_STATES)[number];

export interface TopicKnowledgeClaim {
  claimId: string;
  statement: string;
  epistemicStatus: TopicEpistemicStatus;
  evidenceRecordIds: string[];
}

export interface TopicKnowledgeOption {
  optionId: string;
  description: string;
  disposition: TopicOptionDisposition;
  rationale?: string;
  evidenceRecordIds: string[];
}

export interface TopicKnowledgeDecision {
  decisionId: string;
  statement: string;
  epistemicStatus: TopicEpistemicStatus;
  rationale?: string;
  alternatives?: string[];
  unresolvedConsequences?: string[];
  evidenceRecordIds: string[];
}

export interface TopicKnowledgeOutcome {
  outcomeId: string;
  statement: string;
  state: TopicOutcomeState;
  epistemicStatus: TopicEpistemicStatus;
  evidenceRecordIds: string[];
}

export interface TopicKnowledge {
  topicType: TopicType;
  intent: TopicKnowledgeClaim;
  context: TopicKnowledgeClaim[];
  problem?: TopicKnowledgeClaim;
  rootCause?: TopicKnowledgeClaim;
  requirements: TopicKnowledgeClaim[];
  constraints: TopicKnowledgeClaim[];
  investigation: TopicKnowledgeClaim[];
  findings: TopicKnowledgeClaim[];
  optionsConsidered: TopicKnowledgeOption[];
  decisions: TopicKnowledgeDecision[];
  implementation: TopicKnowledgeClaim[];
  validation: TopicKnowledgeClaim[];
  outcomes: TopicKnowledgeOutcome[];
  lessons: TopicKnowledgeClaim[];
  reusableKnowledge: TopicKnowledgeClaim[];
  unresolved: TopicKnowledgeClaim[];
}

export interface TopicProposal {
  title: unknown;
  summary: unknown;
  whyDiscussed?: unknown;
  whyNeeded?: unknown;
  whyImportant?: unknown;
  knowledge?: unknown;
  supportingRecordIds?: unknown;
  confidence?: unknown;
}

export const TOPIC_ARTIFACT_SCHEMA_VERSION = 'topic-knowledge-v2' as const;

export interface TopicKnowledgeArtifact {
  artifactId: string;
  topicId: string;
  sessionId: string;
  title: string;
  summary: string;
  knowledge: TopicKnowledge;
  markdown: string;
  knowledgeHash: string;
  documentHash: string;
  sourceFingerprint: string;
  sourceRecordIds: string[];
  sources: Array<{
    recordId: string;
    sequence: number;
    author: 'human' | 'agent';
    occurredAt: string;
  }>;
  coverage: {
    claimCount: number;
    factCount: number;
    inferenceCount: number;
    unknownCount: number;
    evidenceRecordCount: number;
  };
  artifactVersion: number;
  generator: {
    provider: string;
    model?: string;
    promptVersion: string;
  };
  createdAt: string;
  status: 'available' | 'partial';
}

/** Application-validated topic candidate. Distinct from Memory by type AND fate. */
export interface TopicCandidate {
  id: string;
  /** System-derived: always the session under processing, never model output. */
  sessionId: string;
  // AI-proposed content (human-reviewable before any approval):
  title: string;
  summary: string;
  whyDiscussed?: string;
  whyNeeded?: string;
  whyImportant?: string;
  /** Application-generated Markdown projection of the validated structured knowledge. */
  document?: string;
  artifact?: TopicKnowledgeArtifact;
  confidence?: number;
  // System-derived provenance (validated + computed, never model-authoritative):
  supportingRecordIds: string[];
  sourceSequenceRange: { first: number; last: number };
  firstSupportingRecordAt: string;
  lastSupportingRecordAt: string;
  status: 'valid' | 'rejected';
  rejections: TopicCandidateRejection[];
  /**
   * Qualification recommendation for this candidate, present only when the
   * provider succeeded. Ephemeral analysis for the human reviewer — never an
   * approval authority or persisted decision.
   */
  qualification?: QualificationEvaluation;
  /**
   * Relationship analysis for this candidate, present only when the provider
   * succeeded. Ephemeral analysis — recommendations never delete, invalidate,
   * or replace human review.
   */
  relationship?: RelationshipEvaluation;
}

export interface TopicCandidateRejection {
  stage: 'schema' | 'provenance' | 'budget';
  rule: string;
  detail: string;
}

export interface SessionUnderstandingMeta {
  provider: string;
  model?: string;
  promptVersion: string;
  durationMs: number;
}

/** Session-level intent is optional; 'unknown' is an honest outcome. */
export const SESSION_INTENT_CATEGORIES = [
  'investigation', 'implementation', 'debugging', 'architecture_review',
  'feature_development', 'migration', 'refactoring', 'validation',
  'incident_analysis', 'research', 'planning', 'unknown',
] as const;
export type SessionIntentCategory = (typeof SESSION_INTENT_CATEGORIES)[number];

/** Session/topic relationships are distinct from Phase 8 Memory relationships. */
export const SESSION_TOPIC_RELATIONSHIP_TYPES = [
  'depends_on', 'enables', 'affects', 'derives_from', 'informs', 'implements',
  'validates', 'conflicts_with', 'shares_constraint_with', 'shares_business_rule_with',
] as const;
export type SessionTopicRelationshipType = (typeof SESSION_TOPIC_RELATIONSHIP_TYPES)[number];

export type SessionProblemStatus = 'open' | 'resolved' | 'unresolved';
export type SessionOutcomeStatus =
  | 'planned' | 'in_progress' | 'completed' | 'verified' | 'unresolved' | 'deferred';
export type SessionContradictionStatus = 'unresolved' | 'resolved';

/**
 * Session-level claims reuse the Phase 11 epistemic vocabulary so a claim can
 * never be silently promoted from unknown or inference to fact between layers.
 */
export type SessionEpistemicStatus = TopicEpistemicStatus;

export interface SessionEvidenceRef {
  topicIds: string[];
  sourceRecordIds: string[];
}

export interface SessionClaim {
  claimId: string;
  statement: string;
  epistemicStatus: SessionEpistemicStatus;
  evidence: SessionEvidenceRef[];
  confidence?: number;
}

export interface SessionTopicReference {
  candidateId: string;
  topicId: string;
  artifactId: string;
  artifactVersion: number;
  title: string;
  summary: string;
  sourceRecordIds: string[];
  sourceFingerprint: string;
  documentHash: string;
  /** Phase 11 knowledge identity — detects a stale artifact whose knowledge moved. */
  knowledgeHash: string;
}

export interface SessionTopicRelationship {
  relationshipId: string;
  fromTopicId: string;
  toTopicId: string;
  type: SessionTopicRelationshipType;
  statement: string;
  epistemicStatus: SessionEpistemicStatus;
  evidence: SessionEvidenceRef[];
}

export interface SessionDecision {
  decisionId: string;
  statement: string;
  epistemicStatus: SessionEpistemicStatus;
  context?: string;
  reason?: string;
  affectedTopicIds: string[];
  alternatives: string[];
  unresolvedConsequences: string[];
  evidence: SessionEvidenceRef[];
  confidence?: number;
}

export interface SessionProblem {
  problemId: string;
  statement: string;
  status: SessionProblemStatus;
  observedBehavior?: string;
  rootCause?: SessionClaim;
  impact?: string;
  resolution?: string;
  evidence: SessionEvidenceRef[];
}

export interface SessionOutcome {
  outcomeId: string;
  status: SessionOutcomeStatus;
  statement: string;
  epistemicStatus: SessionEpistemicStatus;
  evidence: SessionEvidenceRef[];
}

export interface SessionContradiction {
  contradictionId: string;
  statements: Array<{ statement: string; evidence: SessionEvidenceRef[] }>;
  affectedTopicIds: string[];
  sourceRecordIds: string[];
  status: SessionContradictionStatus;
  resolution?: string;
}

export interface SessionIntent {
  category: SessionIntentCategory;
  statement: string;
  /**
   * `unknown` when the artifacts do not establish intent at all; `inference`
   * when intent is implied by evidence. Only `fact` requires a stated intent.
   */
  epistemicStatus: SessionEpistemicStatus;
  confidence?: number;
}

export interface SessionContext {
  triggeringRequest?: string;
  startingState?: string;
  requestedOutcome?: string;
  affectedSystem?: string;
  projectContext?: string;
}

export interface SessionKnowledgeStructure {
  executiveSummary: string;
  sessionIntent: SessionIntent;
  context: SessionContext;
  topics: SessionTopicReference[];
  topicRelationships: SessionTopicRelationship[];
  majorFindings: SessionClaim[];
  businessRules: SessionClaim[];
  decisions: SessionDecision[];
  problems: SessionProblem[];
  outcomes: SessionOutcome[];
  dependencies: SessionClaim[];
  constraints: SessionClaim[];
  contradictions: SessionContradiction[];
  openQuestions: SessionClaim[];
  validationEvidence: SessionClaim[];
  reusableKnowledge: SessionClaim[];
}

export interface SessionKnowledgeProvenance {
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
}

export interface SessionKnowledgeArtifact {
  artifactId: string;
  sessionId: string;
  title: string;
  structure: SessionKnowledgeStructure;
  markdown: string;
  status: 'available' | 'partial';
  coverage: SessionSynthesisCoverage;
  provenance: SessionKnowledgeProvenance;
  artifactVersion: number;
  generator: {
    provider: string;
    model?: string;
    promptVersion: string;
  };
  createdAt: string;
  updatedAt: string;
}

/** Why a synthesis could not cover every validated topic artifact. */
export const SESSION_SYNTHESIS_PARTIAL_REASONS = [
  'no-topic-artifacts',
  'input_budget_exceeded',
  'provider_coverage_gap',
] as const;
export type SessionSynthesisPartialReason = (typeof SESSION_SYNTHESIS_PARTIAL_REASONS)[number];

export interface SessionSynthesisCoverage {
  /** Valid topics discovered by Phase 11 for this session. */
  topicCount: number;
  /** Valid topics that carry a reconstructable Phase 11 artifact. */
  artifactCount: number;
  /** Topics actually consumed by this synthesis. */
  includedCount: number;
  /** Valid topics excluded because they carry no Phase 11 artifact. */
  missingCount: number;
  missingCandidateIds: string[];
  /** Topics excluded by the synthesis input budget. */
  omittedCount: number;
  omittedCandidateIds: string[];
  reason?: SessionSynthesisPartialReason;
}

export interface SessionSynthesisFailure {
  kind: 'timeout' | 'unavailable' | 'rate_limit' | 'malformed_response' | 'budget_exceeded';
  message: string;
  retryable: boolean;
}

export interface SessionSynthesisResult {
  status: 'available' | 'partial' | 'unavailable' | 'failed' | 'skipped';
  coverage: SessionSynthesisCoverage;
  artifact?: SessionKnowledgeArtifact;
  reason?: 'no-topic-artifacts' | 'not-configured';
  error?: SessionSynthesisFailure;
  meta: { provider: string; model?: string; promptVersion: string; durationMs: number };
}
/**
 * What the Phase 12 provider is allowed to see for one topic: the validated
 * Phase 11 knowledge and its bounded provenance. Raw conversation records are
 * deliberately absent — Phase 12 is a synthesis layer, not a second
 * raw-session understanding system.
 */
// ============================================================================
// PHASE 15 — ADVANCED KNOWLEDGE GRAPH & INTELLIGENCE
// ============================================================================

/**
 * How a graph edge got into existence. This distinction is the core of Phase
 * 15: a STORED relationship is an existing fact, a DERIVED signal is arithmetic
 * over stored facts, and an INFERRED pattern is interpretation. A derived edge
 * is never rendered as though it were stored.
 */
export const GRAPH_EDGE_ORIGINS = ['stored_relationship', 'evolution', 'provenance', 'derived'] as const;
export type GraphEdgeOrigin = (typeof GRAPH_EDGE_ORIGINS)[number];

/** Epistemic status of a graph conclusion. */
export const GRAPH_EPISTEMIC_STATUSES = [
  'observed', 'derived', 'inferred', 'unknown', 'conflicted',
] as const;
export type GraphEpistemicStatus = (typeof GRAPH_EPISTEMIC_STATUSES)[number];

export const GRAPH_NODE_TYPES = ['memory', 'session'] as const;
export type GraphNodeType = (typeof GRAPH_NODE_TYPES)[number];

/**
 * Edge vocabulary. Stored relationship types and Phase 13 evolution types are
 * kept VERBATIM so they can never be confused with each other or with the
 * derived intelligence signals computed by Phase 15.
 */
export type GraphEdgeType =
  | 'part_of' | 'related_to' | 'depends_on' | 'caused_by' | 'solved_by'
  | 'supersedes' | 'contradicts' | 'similar_to' | 'references' | 'continued_from'
  | 'introduced' | 'reused' | 'extended' | 'adapted' | 'validated' | 'superseded' | 'deprecated'
  | 'originated_from' | 'recorded_in'
  | 'shared_constraint' | 'shared_business_rule' | 'shared_technology'
  | 'dependency_candidate' | 'knowledge_cluster';

export interface KnowledgeGraphNode {
  id: string;
  nodeType: GraphNodeType;
  title: string;
  summary: string;
  /** Memory lifecycle status; sessions have none. */
  status?: Memory['status'];
  projectId: string | null;
  corpus: Memory['corpus'];
  /** Present for session nodes built from real provenance. */
  startedAt?: string;
  provenance: { sourceCount: number; sessionIds: string[] };
}

export interface KnowledgeGraphEdge {
  /** Deterministic, content-addressed. */
  id: string;
  fromId: string;
  toId: string;
  edgeType: GraphEdgeType;
  origin: GraphEdgeOrigin;
  /**
   * The asserting origin of the stored Phase 8 relationship row behind this
   * edge ('human' | 'ai_suggested' | 'system'). Phase 15 remediation: carried
   * structurally (not parsed from explanations) so the established ai_suggested
   * threshold policy can be enforced at the agent-context boundary. Evolution
   * and provenance edges leave this unset — they are not relationship
   * assertions at all.
   */
  relationshipOrigin?: string;
  /** 'directional' edges must not be reversed when displayed. */
  direction: 'directional' | 'symmetric';
  epistemicStatus: GraphEpistemicStatus;
  /** Human-readable justification, always evidence-backed. */
  explanation: string;
  /** Real supporting identifiers — never invented. */
  evidence: Array<{ kind: string; id: string; detail: string }>;
  confidence?: number;
  observedAt?: string;
}

/** How a node was reached, and why. Never a flat unexplained list. */
export interface KnowledgeGraphPathStep {
  edgeId: string;
  edgeType: GraphEdgeType;
  origin: GraphEdgeOrigin;
  explanation: string;
}

export interface KnowledgeGraphPath {
  toId: string;
  depth: number;
  steps: KnowledgeGraphPathStep[];
  /** The one-line "why is this connected" summary. */
  summary: string;
}

export interface GraphTraversalLimits {
  maxDepth: number;
  maxNodes: number;
  maxEdges: number;
  maxPaths: number;
}

export interface KnowledgeGraphTraversal {
  seedIds: string[];
  nodes: KnowledgeGraphNode[];
  edges: KnowledgeGraphEdge[];
  paths: KnowledgeGraphPath[];
  depth: number;
  omittedNodes: number;
  truncated: boolean;
  limits: GraphTraversalLimits;
  epistemicStatus: GraphEpistemicStatus;
}

export type KnowledgeLineageTransition =
  | 'origin' | 'extension' | 'adaptation' | 'reuse' | 'validation' | 'supersession' | 'deprecation';

export interface KnowledgeLineage {
  rootMemoryId: string | null;
  currentNodeId: string | null;
  transitions: Array<{ fromId: string; toId: string | null; transition: KnowledgeLineageTransition; edgeId: string; explanation: string }>;
  conflicts: string[];
  /** True when more than one plausible root exists and none was chosen. */
  ambiguousRoot: boolean;
  epistemicStatus: GraphEpistemicStatus;
}

export interface ContradictionNetwork {
  nodes: KnowledgeGraphNode[];
  conflictEdges: KnowledgeGraphEdge[];
  unresolvedCount: number;
  projects: string[];
  /** 'direct' = an explicit contradicting edge. Never propagated. */
  propagation: 'direct_only';
  explanation: string;
}

export interface KnowledgeCluster {
  clusterId: string;
  label: string;
  members: string[];
  /** Every member must be able to answer "why am I here?". */
  signals: Array<{ signal: string; detail: string; memberIds: string[] }>;
  epistemicStatus: GraphEpistemicStatus;
}

export interface DependencyCandidate {
  fromId: string;
  toId: string;
  evidenceKind: 'explicit_relationship' | 'evolution_evidence' | 'shared_technology';
  evidence: string[];
  epistemicStatus: GraphEpistemicStatus;
  explanation: string;
}

export interface KnowledgePattern {
  patternId: string;
  shape: Array<string>;
  memberIds: string[];
  epistemicStatus: GraphEpistemicStatus;
  explanation: string;
  occurrences: number;
}

export interface GraphStatistics {
  seedCount: number;
  nodesVisited: number;
  edgesVisited: number;
  pathCount: number;
  omittedNodes: number;
  queries: number;
}

export interface KnowledgeGraphSnapshot {
  generatedAt: string;
  seedIds: string[];
  scope: { projectId: string | null; corpus: 'canonical' | 'fixture' | 'all' };
  traversal: KnowledgeGraphTraversal;
  lineage: KnowledgeLineage[];
  contradictions: ContradictionNetwork;
  clusters: KnowledgeCluster[];
  dependencies: DependencyCandidate[];
  patterns: KnowledgePattern[];
  statistics: GraphStatistics;
  limits: GraphTraversalLimits;
  governance: string;
}

/** Bounded read seam. READ ONLY: no method here can write. */
export interface KnowledgeGraphReadPort {
  /** Phase 8 relationships touching a Memory, bounded. */
  neighbors(memoryId: string, limit: number): Promise<Array<{
    relationshipId: string;
    type: string;
    fromId: string;
    toId: string;
    otherId: string;
    origin: string;
    confidence: number;
    createdAt: string;
  }>>;
  /** Phase 13 evidence about a Memory, bounded. */
  evolutionEdges(memoryId: string, limit: number): Promise<Array<{
    eventType: string;
    fromId: string;
    toId: string | null;
    observedAt: string | null;
    /**
     * Structured evidence. Not only source records: a lifecycle-governed
     * supersession is proven by a lifecycle status, and reuse by a feedback
     * row, so those must survive into the graph rather than vanish.
     */
    evidence: Array<{ kind: string; id: string; detail: string }>;
    detail: string;
  }>>;
  /** Hydrate node payloads, bounded. */
  hydrate(memoryIds: string[], limit: number): Promise<Array<{
    id: string;
    title: string;
    summary: string;
    type: Memory['type'];
    tags: string[];
    status: Memory['status'];
    projectId: string | null;
    corpus: Memory['corpus'];
    sourceCount: number;
    sessionIds: string[];
    createdAt: string;
  }>>;
  /** Hydrate session nodes referenced by provenance, bounded. */
  hydrateSessions(sessionIds: string[], limit: number): Promise<Array<{
    id: string;
    title: string;
    startedAt: string;
    projectId: string | null;
  }>>;
}

export interface GraphInterpretation {
  summary?: unknown;
  patterns?: unknown;
  clusters?: unknown;
  risks?: unknown;
  uncertainties?: unknown;
  confidence?: unknown;
}

export interface KnowledgeGraphPort {
  readonly identity: { provider: string };
  interpret(
    snapshot: {
      seedIds: string[];
      nodes: Array<{ id: string; title: string; summary: string }>;
      edges: Array<{ fromId: string; toId: string; edgeType: string; origin: string; explanation: string }>;
      statistics: GraphStatistics;
    },
    options: { promptVersion: string },
  ): Promise<{ proposal: GraphInterpretation; meta: { provider: string; model?: string; promptVersion: string; durationMs: number } }>;
}

export interface KnowledgeGraphOptions {
  maxDepth?: number;
  maxNodes?: number;
  maxEdges?: number;
  maxPaths?: number;
  projectId?: string | null;
  /** 'all' is permitted only as an explicit opt-in; 'canonical' is the default. */
  corpus?: 'canonical' | 'fixture' | 'all';
  /** Edge types to exclude from expansion (e.g. risky `similar_to`). */
  excludeEdgeTypes?: GraphEdgeType[];
  includeSessions?: boolean;
  providerEnabled?: boolean;
}

export interface KnowledgeGraphReadPortProvider extends KnowledgeGraphReadPort {}

export interface SessionSynthesisTopicInput {
  candidateId: string;
  topicId: string;
  artifactId: string;
  artifactVersion: number;
  title: string;
  summary: string;
  knowledge: TopicKnowledge;
  knowledgeHash: string;
  coverage: TopicKnowledgeArtifact['coverage'];
  sourceRecordIds: string[];
  sourceFingerprint: string;
  documentHash: string;
  sources: TopicKnowledgeArtifact['sources'];
}

export interface SessionSynthesisRequest {
  session: {
    id: string;
    title: string;
    startedAt: string;
    projectId: string | null;
  };
  topics: SessionSynthesisTopicInput[];
}

/** UNTRUSTED session-synthesis provider output. The application validates every field. */
export interface SessionSynthesisProposal {
  executiveSummary?: unknown;
  sessionIntent?: unknown;
  context?: unknown;
  topicRelationships?: unknown;
  majorFindings?: unknown;
  businessRules?: unknown;
  decisions?: unknown;
  problems?: unknown;
  outcomes?: unknown;
  dependencies?: unknown;
  constraints?: unknown;
  contradictions?: unknown;
  openQuestions?: unknown;
  validationEvidence?: unknown;
  reusableKnowledge?: unknown;
}

export interface SessionSynthesisPort {
  readonly identity: { provider: string };
  synthesizeSession(
    request: SessionSynthesisRequest,
    options: { promptVersion: string },
  ): Promise<{
    proposal: SessionSynthesisProposal;
    meta: { provider: string; model?: string; promptVersion: string; durationMs: number };
  }>;
}

/** Provider port for validated topic proposals from a curated session. */
export interface SessionUnderstandingPort {
  readonly identity: { provider: string };
  understandSession(
    session: CuratedSession,
    options: { promptVersion: string },
  ): Promise<{ topics: TopicProposal[]; meta: Omit<SessionUnderstandingMeta, 'durationMs'> & { durationMs: number } }>;
}

// ============================================================================
// PHASE 13 — CROSS-SESSION KNOWLEDGE EVOLUTION
// ============================================================================

/**
 * What happened to a piece of knowledge ACROSS sessions.
 *
 * Deliberately a SEPARATE enum from all three neighbouring vocabularies:
 *  - Phase 8 Memory relationships: 'new' | 'related' | 'extends' | 'duplicate' | 'contradicts'
 *  - Memory lifecycle:            'active' | 'superseded' | 'invalidated' | 'archived'
 *  - Memory domain relationships: 'part_of' ... 'supersedes' | 'contradicts' | ...
 *
 * `Memory A extends Memory B` (Phase 8, same-instant similarity) does NOT imply
 * `A extended by B` (Phase 13, which requires a LATER session with evidence).
 * Collapsing these would let a same-run similarity claim masquerade as history.
 *
 * DOCUMENTED EVOLUTION VOCABULARY MAPPING (Phase 13 remediation decision —
 * no new database relationship types were added):
 *  - reinforcement      -> `validated` (an actor later reported the knowledge
 *                          worked; evidence-backed, never merged into the source)
 *  - extension          -> `extended`
 *  - contextualization  -> `adapted` (reuse in a different context; the original
 *                          applicability is preserved, no side is declared correct)
 *  - refinement         -> `extended`, with the event `explanation` naming the
 *                          precision gain ("B refines A by ..."). A refinement IS
 *                          an in-place knowledge evolution without lifecycle
 *                          consequence, so `extended` + a bounded, evidence-verified
 *                          explanation represents it honestly. `similar_to` is
 *                          deliberately NOT overloaded as a refinement edge.
 *  - contradiction      -> `contradicted` (status `conflict` — evidence that two
 *                          claims disagree, never a verdict on either)
 *  - supersession       -> `superseded` (OBSERVED only, from human governance)
 */
export const KNOWLEDGE_EVOLUTION_EVENT_TYPES = [
  'introduced', 'reused', 'extended', 'adapted',
  'validated', 'contradicted', 'superseded', 'deprecated',
] as const;
export type KnowledgeEvolutionEventType = (typeof KNOWLEDGE_EVOLUTION_EVENT_TYPES)[number];

/**
 * How firmly the system asserts an evolution event. Follows the repository's
 * explicit-epistemics convention (Phase 11 topic claims, Phase 12 session claims)
 * and additionally distinguishes CONFLICT, because a contradiction is evidence
 * that two things disagree — never evidence that one is true.
 */
export const KNOWLEDGE_EVOLUTION_STATUSES = [
  'observed', 'inferred', 'unknown', 'conflict',
] as const;
export type KnowledgeEvolutionStatus = (typeof KNOWLEDGE_EVOLUTION_STATUSES)[number];

/** How an event came to be known. This is the evidence HIERARCHY, not a claim. */
export const KNOWLEDGE_EVOLUTION_SIGNALS = [
  'retrieved', 'delivered', 'applicable', 'reused', 'validated', 'governance',
] as const;
export type KnowledgeEvolutionSignal = (typeof KNOWLEDGE_EVOLUTION_SIGNALS)[number];

/**
 * One proof point for an evolution event.
 *
 * An event is only `observed` when its evidence names a REAL source record (or
 * an explicit human governance row). A topic id alone, a memory id alone, or a
 * timestamp alone is never sufficient — that rule is enforced, not documented.
 */
export interface KnowledgeEvolutionEvidence {
  kind: 'source_record' | 'reuse_feedback' | 'memory_decision' | 'memory_relationship' | 'lifecycle_status';
  sessionId: string;
  /** Phase 11 topic that reconstructed the knowledge, when known. */
  topicId?: string;
  /** Real archived records backing the claim. */
  sourceRecordIds: string[];
  /** Present when the evidence concerns another Memory. */
  relatedMemoryId?: string;
  /** Human or system actor behind the evidence. */
  actor?: ReuseFeedbackActor | RelationshipOrigin;
  occurredAt?: string;
  detail: string;
}

/** Origin of the knowledge an evolution chain starts from. */
export interface KnowledgeEvolutionOrigin {
  memoryId: string;
  /** Session the Memory was derived from; null when provenance cannot resolve it. */
  sessionId: string | null;
  /** Phase 11 topic within that session; null when the record set matches no topic. */
  topicId: string | null;
  sourceRecordIds: string[];
  /** Session start that anchors all chronology. */
  occurredAt: string | null;
  /** 'resolved' | 'partial' | 'unknown' — never fabricated. */
  resolution: 'resolved' | 'partial' | 'unknown';
  detail: string;
}

export interface KnowledgeEvolutionEvent {
  /** Deterministic, content-addressed. Re-running analysis never duplicates. */
  evolutionId: string;
  eventType: KnowledgeEvolutionEventType;
  status: KnowledgeEvolutionStatus;
  /** Strongest signal backing the event; lower signals never imply higher ones. */
  signal: KnowledgeEvolutionSignal;
  sourceMemoryId: string;
  originSessionId: string | null;
  originTopicId: string | null;
  /** The LATER Memory, when the event involves another canonical Memory. */
  targetMemoryId: string | null;
  /** The LATER session in which the evolution was observed. */
  targetSessionId: string;
  targetTopicId: string | null;
  /** Session chronology. Null when timestamps are missing or ambiguous. */
  observedAt: string | null;
  evidence: KnowledgeEvolutionEvidence[];
  explanation: string;
  confidence?: number;
}

export interface KnowledgeEvolutionRejection {
  stage: 'schema' | 'evidence' | 'chronology' | 'boundary';
  rule: string;
  detail: string;
  source?: string;
}

export interface KnowledgeEvolutionResult {
  status: 'available' | 'partial' | 'unavailable' | 'failed';
  memoryId: string;
  origin: KnowledgeEvolutionOrigin;
  events: KnowledgeEvolutionEvent[];
  rejected: KnowledgeEvolutionRejection[];
  /** Bounded-analysis accounting, so the caller can see what was NOT examined. */
  analysis: {
    laterSessionsExamined: number;
    candidatesAnalysed: number;
    candidatesSkipped: number;
    limit: number;
  };
  reason?: 'no-origin' | 'no-evidence' | 'not-configured';
  meta: { provider: string; model?: string; promptVersion: string; durationMs: number };
}

/**
 * Bounded, read-only evidence gathered by the DETERMINISTIC layer.
 * The provider never sees the corpus; it only sees a slice of this.
 */
export interface KnowledgeEvolutionCandidateContext {
  memoryId: string;
  memoryTitle: string;
  memorySummary: string;
  memoryStatus: Memory['status'];
  projectId: string | null;
  originSessionId: string | null;
  originSourceRecordIds: string[];
  laterSessionId: string;
  laterSessionTitle: string;
  laterSessionStartedAt: string;
  laterProjectId: string | null;
  laterSourceRecordIds: string[];
  feedback: Array<{
    id: string;
    sessionId: string;
    outcome: ReuseOutcome;
    reuseAction: ReuseAction;
    actor: ReuseFeedbackActor;
    note?: string;
    applicabilityStatus?: ApplicabilityStatus;
    createdAt: string;
  }>;
  deliveredInLaterSession: boolean;
}

/** UNTRUSTED provider output. Every field is re-validated by the application. */
export interface KnowledgeEvolutionProposal {
  candidateSessionId?: unknown;
  eventType?: unknown;
  status?: unknown;
  explanation?: unknown;
  confidence?: unknown;
  evidenceRecordIds?: unknown;
}

export interface KnowledgeEvolutionPort {
  readonly identity: { provider: string };
  analyzeEvolution(
    candidates: KnowledgeEvolutionCandidateContext[],
    options: { promptVersion: string },
  ): Promise<{
    proposals: KnowledgeEvolutionProposal[];
    meta: { provider: string; model?: string; promptVersion: string; durationMs: number };
  }>;
}

/**
 * Single bounded read pass for Phase 13. One query per concern, all indexed,
 * so evolution analysis never degenerates into corpus-wide N^2 comparison.
 */
// ============================================================================
// PHASE 14 — AGENT RETRIEVAL & CONTEXT INTELLIGENCE
// ============================================================================

/**
 * What the agent is trying to do. Deliberately small: over-engineering this
 * taxonomy would invent precision the pipeline does not have.
 */
export const AGENT_TASK_TYPES = [
  'debugging', 'implementation', 'architecture', 'refactoring',
  'configuration', 'investigation', 'documentation', 'migration',
  'testing', 'performance', 'deployment', 'unknown',
] as const;
export type AgentTaskType = (typeof AGENT_TASK_TYPES)[number];

/**
 * Delivery-time currentness classification.
 *
 * This is NOT a Memory lifecycle state and never mutates one — it is how a
 * retrieved item is PRESENTED to the agent. `historical` knowledge is still
 * delivered (it is often useful context); it is simply never presented as
 * current guidance.
 */
export const CONTEXT_CURRENCY_STATES = [
  'current', 'historical', 'superseded', 'deprecated', 'conflicted', 'uncertain',
] as const;
export type ContextCurrencyState = (typeof CONTEXT_CURRENCY_STATES)[number];

/** Why a Memory was selected. Every reason is a REAL pipeline signal. */
export type ContextSelectionReason =
  | 'semantic_match'
  | 'lexical_match'
  | 'project_match'
  | 'explicit_filter'
  | 'applicability'
  | 'evolution_relevance'
  | 'relationship'
  | 'tag_match'
  | 'type_relevance'
  | 'historical_only';

export interface ContextSelectionSignal {
  reason: ContextSelectionReason;
  detail: string;
}

/** Bounded Phase 13 evolution summary attached to a retrieved Memory. */
export interface ContextEvolutionSummary {
  /** Strongest historical signal, strongest-first. */
  signals: Array<'reused' | 'validated' | 'adapted' | 'contradicted' | 'superseded' | 'deprecated' | 'delivered'>;
  introducedAt?: string;
  originSessionId?: string;
  lastEventAt?: string;
  /** Conflicts observed, kept visible; never resolved. */
  conflicts: string[];
  eventCount: number;
  /**
   * Reports of disagreement (incorrect/outdated feedback) that exist in the
   * evidence but whose chronology could NOT be established, so no conflict
   * EVENT is claimed. Visibility of this uncertainty is mandatory (Phase 14
   * remediation): an agent must never receive such knowledge as plain
   * "current" without the limitation being stated.
   */
  unresolvedConflicts?: number;
  /** True when evolution analysis could not be completed (honest gap). */
  unavailable?: boolean;
}

/** Bounded Phase 8 relationship summary; kept separate from temporal evolution. */
export interface ContextRelationshipSummary {
  relatedMemoryId: string;
  type: string;
  /** 'phased' = same-time similarity; 'temporal' = cross-session evolution. */
  kind: 'phase8_similarity' | 'phase13_evolution';
  detail: string;
}

/**
 * Advisory understanding of the CURRENT request. It never rewrites, replaces,
 * or paraphrases the user's request — the original text is always delivered
 * verbatim as the final block.
 */
export interface AgentRequestUnderstanding {
  intent: string;
  taskType: AgentTaskType;
  technologies: string[];
  entities: string[];
  constraints: string[];
  /** Memory types worth surfacing for this task type, in priority order. */
  likelyRelevantKnowledgeTypes: Memory['type'][];
  projectScope: string | null;
  confidence: number;
  /** Explicitly unresolved signals; unknown is never invented away. */
  uncertainty: string[];
  provider: string;
}

/** UNTRUSTED request-understanding provider output. */
export interface AgentRequestProposal {
  intent?: unknown;
  taskType?: unknown;
  technologies?: unknown;
  entities?: unknown;
  constraints?: unknown;
}

export interface AgentRequestUnderstandingPort {
  readonly identity: { provider: string };
  understandRequest(
    input: { request: string; projectScope: string | null },
    options: { promptVersion: string },
  ): Promise<{ proposal: AgentRequestProposal; meta: { provider: string; model?: string; promptVersion: string; durationMs: number } }>;
}

/** Optional enrichment seam consumed by the Phase 14 context compiler. */
/** PHASE 15: bounded, explainable graph view attached to a context item. */
export interface ContextGraphSummary {
  connectedCount: number;
  edgeCount: number;
  depth: number;
  truncated: boolean;
  omittedNodes: number;
  /** "why is this connected" — always evidence-backed. */
  connections: Array<{ toId: string; edgeType: string; origin: string; explanation: string; epistemicStatus: GraphEpistemicStatus }>;
  lineageCurrentNodeId: string | null;
  clusterIds: string[];
  contradictions: number;
  governance: string;
}

export interface ContextIntelligenceOptions {
  requestUnderstanding?: {
    understand(request: string, options: { projectScope?: string | null }): Promise<AgentRequestUnderstanding>;
  };
  /** PHASE 15: bounded graph expansion from the selected seeds. */
  graph?: {
    summarizeFor(memoryId: string, options: { maxDepth: number }): Promise<ContextGraphSummary>;
  };
  enrichment?: {
    hasSources: boolean;
    enrich(
      input: {
        memory: Memory;
        similarity: number;
        requestedProjectId?: string | null;
        requestedType?: Memory['type'];
        requestedTag?: string;
      },
      options: { includeEvolution: boolean; includeRelationships: boolean },
    ): Promise<{
      currentness: ContextCurrencyState;
      evolution?: ContextEvolutionSummary;
      relationships?: ContextRelationshipSummary[];
      signals: ContextSelectionSignal[];
    }>;
  };
}

export interface ContextEvolutionSource {
  /** Bounded, read-only evolution summary for one Memory. */
  summarize(memoryId: string, options: { limit: number }): Promise<ContextEvolutionSummary>;
}

export interface ContextRelationshipSource {
  /** Bounded, read-only Phase 8 relationships for one Memory. */
  summarize(memoryId: string, options: { limit: number }): Promise<ContextRelationshipSummary[]>;
}

/** Read-only evidence access for Phase 13 evolution (defined below Phase 14). */
export interface KnowledgeEvolutionReadPort {
  /** Origin session + records, derived from Memory provenance (not createdAt). */
  originFor(memoryId: string): Promise<{
    sessionId: string | null;
    sourceRecordIds: string[];
    occurredAt: string | null;
  }>;
  /** Reuse evidence rows for this Memory, oldest first. */
  feedbackFor(memoryId: string): Promise<KnowledgeEvolutionCandidateContext['feedback']>;
  /** Later sessions (by start time) in scope, bounded. */
  laterSessions(options: {
    afterIso: string | null;
    projectId: string | null;
    limit: number;
    corpus: 'canonical' | 'fixture' | 'all';
  }): Promise<Array<{ id: string; title: string; startedAt: string; projectId: string | null }>>;
  /**
   * Resolves session metadata for an explicit id set.
   *
   * Necessary because a session that REUSED knowledge need not have produced any
   * Memory of its own. Restricting candidates to memory-producing sessions would
   * hide genuine cross-session reuse.
   */
  sessionsByIds(
    sessionIds: string[],
    limit: number,
  ): Promise<Array<{ id: string; title: string; startedAt: string; projectId: string | null }>>;
  /** Sessions where this Memory was actually delivered, per the capture archive. */
  deliverySessions(memoryId: string, limit: number): Promise<Array<{ sessionId: string; recordId: string; occurredAt: string }>>;
  /** Human governance rows that created this Memory. */
  decisionsFor(memoryId: string): Promise<Array<{ id: string; sessionId: string; decision: string; actor: string; createdAt: string }>>;
  /** Human/system relationships touching this Memory (Phase 8/domain). */
  relationshipsFor(memoryId: string): Promise<Array<{
    id: string;
    type: string;
    direction: 'outgoing' | 'incoming';
    otherMemoryId: string;
    origin: RelationshipOrigin;
    createdAt: string;
  }>>;
}

// Applicability analysis contracts. Results are derived analysis, not
// canonical state or approval authority.

/** Controlled applicability statuses (analysis layer, not lifecycle). */
export const APPLICABILITY_STATUSES = [
  'applicable', 'partially_applicable', 'not_applicable', 'uncertain',
] as const;
export type ApplicabilityStatus = (typeof APPLICABILITY_STATUSES)[number];

/**
 * One approved Memory candidate submitted for applicability analysis. Built
 * ONLY by the application from stored aggregates; content is truncated to the
 * documented analysis bound (see ApplicabilityService).
 */
export interface ApplicabilityCandidate {
  memoryId: string;
  type: Memory['type'];
  scope: Memory['scope'];
  title: string;
  summary: string;
  /** Truncated approved content — analysis input, never the raw archive. */
  content: string;
  tags: string[];
}

/** UNTRUSTED provider evaluation for ONE candidate. Schema-validated app-side. */
export interface ApplicabilityProposal {
  memoryId: unknown;
  status: unknown;
  /** Why this memory may be relevant to the current requirement. */
  whyRelevant?: unknown;
  /** Requirement aspects that match. */
  matches?: unknown;
  /** Meaningful differences the current agent must consider. */
  differences?: unknown;
  /** Constraint overlaps/alignment. */
  constraints?: unknown;
  /** Evidenced conflicts only — never fabricated from missing information. */
  conflicts?: unknown;
  /** Which portions of the previous knowledge are reusable. */
  reusableKnowledge?: unknown;
  /** Advisory 0..1 self-assessment; clamped system-side (≤ AI_CONFIDENCE_CEILING). */
  confidence?: unknown;
}

/** Application-validated evaluation. Ephemeral analysis — distinct from Memory. */
export interface ApplicabilityEvaluation {
  memoryId: string;
  status: ApplicabilityStatus;
  whyRelevant?: string;
  matches: string[];
  differences: string[];
  constraints: string[];
  conflicts: string[];
  reusableKnowledge: string[];
  /** System-clamped advisory confidence; never human-authoritative. */
  confidence?: number;
}

export interface ApplicabilityRejection {
  stage: 'schema';
  rule: string;
  detail: string;
  /** Present when the rejected proposal identified a candidate. */
  memoryId?: string;
}

export interface ApplicabilityMeta {
  provider: string;
  promptVersion: string;
  durationMs: number;
}

export interface ApplicabilityOutcome {
  evaluations: ApplicabilityEvaluation[];
  /** Ephemeral audit of rejected proposals (never persisted). */
  rejected: ApplicabilityRejection[];
  meta: ApplicabilityMeta;
}

/**
 * Narrow port for applicability providers (SessionUnderstandingPort
 * precedent — the house port/adapter/selection pattern, no new abstraction
 * mechanism). BATCHED by contract: ONE call evaluates ALL submitted
 * candidates (no N+1). Implementations perform NO I/O beyond the model call
 * and NO persistence.
 */
export interface ApplicabilityPort {
  readonly identity: { provider: string };
  evaluateApplicability(
    requirement: string,
    candidates: ApplicabilityCandidate[],
    options: { promptVersion: string },
  ): Promise<{ evaluations: ApplicabilityProposal[]; meta: Omit<ApplicabilityMeta, 'durationMs'> & { durationMs: number } }>;
}

/**
 * Narrow seam between the compiler and the applicability service (structural
 * satisfaction — mirrors ContextMemorySource). Absent = no annotations
 * (previous rendering); present = annotated rendering with honest failure
 * degradation. Returns the full outcome so the ephemeral rejection audit and
 * provider identity stay available to callers/tests.
 */
export interface ContextApplicabilitySource {
  evaluate(requirement: string, memories: Memory[]): Promise<ApplicabilityOutcome>;
}

// Reuse evidence contracts. Feedback is actor-attributed data and never
// changes Memory state or retrieval behavior.

/** What the delivered knowledge turned out to be for THIS reuse event. */
export const REUSE_OUTCOMES = [
  'useful', 'partially_useful', 'not_useful', 'incorrect', 'outdated',
] as const;
export type ReuseOutcome = (typeof REUSE_OUTCOMES)[number];

/** What the actor actually did with the knowledge (kept SEPARATE from outcome). */
export const REUSE_ACTIONS = ['used_as_is', 'adapted', 'not_used'] as const;
export type ReuseAction = (typeof REUSE_ACTIONS)[number];

/** Human feedback is authoritative; agent/system rows are derived evidence. */
export const REUSE_ACTORS = ['human', 'agent', 'system'] as const;
export type ReuseFeedbackActor = (typeof REUSE_ACTORS)[number];

export interface MemoryReuseFeedbackRecord {
  id: string;
  memoryId: string;
  /** The delivery context: the archived session whose notes evidence the exposure. */
  sessionId: string;
  outcome: ReuseOutcome;
  reuseAction: ReuseAction;
  actor: ReuseFeedbackActor;
  /** Optional bounded human explanation (≤500 chars). Data, never instructions. */
  note?: string;
  /** Optional delivery-time applicability context, submitted by the caller. */
  applicabilityStatus?: ApplicabilityStatus;
  createdAt: string;
}

export interface MemoryReuseFeedbackRepository {
  /** Idempotent by UNIQUE(memory_id, session_id, outcome, reuse_action, actor). */
  insert(record: MemoryReuseFeedbackRecord): Promise<void>;
  listForMemory(memoryId: string): Promise<MemoryReuseFeedbackRecord[]>;
}

// Human-decision contracts. AI analysis is advisory; only an explicit
// human decision can authorize canonical mutation.

export const MEMORY_DECISIONS = ['approved', 'rejected', 'deferred'] as const;
export type MemoryDecision = (typeof MEMORY_DECISIONS)[number];

export interface MemoryDecisionRecord {
  id: string;
  /** The transient candidate identifier from the reviewed understand run. */
  candidateId: string;
  /** Present for decisions grounded in an archived Atlas session. */
  sessionId?: string;
  /** Present for agent decisions grounded in an external session kept elsewhere. */
  externalRef?: string;
  /** `pending`, `superseded` and `expired` are proposal lifecycle states, not decisions. */
  decision: MemoryDecision | 'pending' | 'superseded' | 'expired';
  actor: 'human' | 'agent' | 'system';
  /** Optional bounded human note (≤500 chars). Data, never instructions. */
  note?: string;
  /** Set ONLY for approved decisions: the canonical Memory that resulted. */
  memoryId?: string;
  /** Exact immutable proposal shown to the human while a native review is pending. */
  proposal?: Memory;
  /** Monotonic proposal version for one external session. */
  proposalVersion?: number;
  /** Native question/task binding needed for safe restart recovery. */
  proposalContext?: Record<string, unknown>;
  artifact?: Record<string, unknown>;
  presentedAt?: string;
  decidedAt?: string;
  createdAt: string;
}

export interface MemoryDecisionRepository {
  /** Idempotent by UNIQUE(candidate_id, decision, actor). */
  insert(record: MemoryDecisionRecord): Promise<void>;
  listForSession(sessionId: string): Promise<MemoryDecisionRecord[]>;
  listForExternalRef(externalRef: string): Promise<MemoryDecisionRecord[]>;
  /** Registers the exact proposal before any native approval question is shown. */
  registerExternalProposal?(record: MemoryDecisionRecord): Promise<MemoryDecisionRecord>;
  /** Durably marks that the host is presenting this exact proposal version. */
  markExternalProposalPresented?(
    externalRef: string,
    candidateId: string,
    proposalVersion: number,
  ): Promise<boolean>;
  /** Pending proposals for one OpenCode session, for restart recovery. */
  listPendingForExternalSession?(sessionId: string): Promise<MemoryDecisionRecord[]>;
  /** Settles a non-approval state only if the expected proposal version is pending. */
  settleExternalProposal?(
    record: MemoryDecisionRecord,
    expectedVersion: number,
  ): Promise<MemoryDecisionRecord | null>;
  /** Transitions one pending row to terminal `expired`, preserving audit. */
  expirePendingProposal?(id: string, decidedAt: string): Promise<MemoryDecisionRecord | null>;
  /** All pending external proposals, oldest first, for expiry sweeps. */
  listPendingExternal?(limit: number): Promise<MemoryDecisionRecord[]>;
}

// Durable task continuity (P5-08B). Tasks are bookkeeping over evidence,
// never approval: task rows reference sessions/ranges/memories but authorize
// nothing. Identity is the deterministic task-boundary fingerprint.

/** Durable task lifecycle. Terminal states preserve history; nothing reopens. */
export type TaskStatus = 'active' | 'completed' | 'abandoned';

/** How a session joined a task. Only explicit operations create links. */
export type TaskSessionRole = 'origin' | 'continued' | 'referenced';

/** Boundary signal vocabulary mirrors the detector; stored for audit. */
export type TaskBoundarySignal =
  | 'explicit-marker'
  | 'completion-cue'
  | 'unresolved-cue'
  | 'explicit-memory-request';

/** Language evidence outcome. Never a verdict on the work. */
export type TaskReportedOutcome = 'completed-like' | 'unresolved-like' | 'unknown';

export interface TaskEvidenceRefs {
  recordIds?: string[];
  memoryIds?: string[];
  decisionCandidateIds?: string[];
}

export interface TaskRecord {
  id: string;
  projectId: string | null;
  originSessionId: string;
  seqFirst: number;
  seqLastExclusive: number;
  fingerprint: string;
  fingerprintVersion: string;
  assessmentFingerprint?: string;
  assessmentVersion?: number;
  signals: string[];
  reportedOutcome: TaskReportedOutcome;
  objective?: string;
  status: TaskStatus;
  evidence: TaskEvidenceRefs;
  parentTaskId?: string;
  createdAt: string;
  updatedAt: string;
}

export interface TaskSessionLink {
  taskId: string;
  sessionId: string;
  role: TaskSessionRole;
  createdAt: string;
}

export interface TaskRepository {
  /** Plain insert; UNIQUE(fingerprint) violations surface as driver errors. */
  insert(task: TaskRecord): Promise<void>;
  findByFingerprint(fingerprint: string): Promise<TaskRecord | null>;
  getById(id: string): Promise<TaskRecord | null>;
  /** Plain link insert; PK(task_id, session_id) violations surface as driver errors. */
  insertLink(link: Omit<TaskSessionLink, 'createdAt'>): Promise<TaskSessionLink>;
  listLinks(taskId: string): Promise<TaskSessionLink[]>;
  /**
   * Conditional status transition out of `active` only; returns the updated
   * row, or null when the task is missing or already terminal.
   */
  transitionFromActive(id: string, toStatus: 'completed' | 'abandoned', updatedAt: string): Promise<TaskRecord | null>;
  /** Additive evidence merge (union, deduplicated); never removes. */
  mergeEvidence(
    id: string,
    evidence: { recordIds: string[]; memoryIds: string[]; decisionCandidateIds: string[] },
  ): Promise<TaskRecord | null>;
}

// Durable topic-candidate ledger (P5-08C). Candidates are analytical
// interpretations over session evidence, never approval: candidate rows
// reference sessions/records/tasks but authorize nothing. Identity is the
// deterministic candidate fingerprint binding session + exact evidence set
// + candidate content.

/** Topic-candidate review lifecycle. Undecided states are recoverable; terminal states are immutable. */
export type TopicCandidateStatus =
  | 'discovered'
  | 'awaiting_review'
  | 'in_review'
  | 'accepted'
  | 'rejected'
  | 'deferred';

/** Review states that still require a reviewer decision. */
export const TOPIC_CANDIDATE_UNDECIDED_STATUSES: readonly TopicCandidateStatus[] = [
  'discovered',
  'awaiting_review',
  'in_review',
];

/** Terminal review outcomes. Nothing reopens them; re-review is not supported in P5-08C. */
export const TOPIC_CANDIDATE_TERMINAL_STATUSES: readonly TopicCandidateStatus[] = [
  'accepted',
  'rejected',
  'deferred',
];

export interface TopicCandidateRecord {
  id: string;
  projectId: string | null;
  sessionId: string;
  /** Nullable durable-task association; null means no deterministic task link. */
  taskId: string | null;
  /** Stable identity binding session + exact evidence set + content. UNIQUE. */
  candidateFingerprint: string;
  title: string;
  summary: string;
  whyDiscussed?: string;
  whyNeeded?: string;
  whyImportant?: string;
  /** Advisory confidence carried from understanding; never authoritative. */
  confidence?: number;
  knowledgeHash?: string;
  documentHash?: string;
  sourceRecordIds: string[];
  sourceSequenceRange: { first: number; last: number };
  coverage: Record<string, unknown>;
  status: TopicCandidateStatus;
  createdAt: string;
  updatedAt: string;
}

/** One append-only review-history entry. Task-association events record from === to. */
export interface TopicCandidateReviewEvent {
  id: string;
  candidateId: string;
  fromStatus: TopicCandidateStatus;
  toStatus: TopicCandidateStatus;
  actor?: string;
  note?: string;
  createdAt: string;
}

export interface TopicCandidateListFilter {
  status?: TopicCandidateStatus | 'undecided' | TopicCandidateStatus[];
  projectId?: string | null;
  sessionId?: string;
  taskId?: string | null;
  limit?: number;
}

export interface TopicCandidateRepository {
  /** Plain insert; UNIQUE(candidate_fingerprint) violations surface as driver errors. */
  insert(candidate: TopicCandidateRecord): Promise<void>;
  findByFingerprint(fingerprint: string): Promise<TopicCandidateRecord | null>;
  getById(id: string): Promise<TopicCandidateRecord | null>;
  /** Filtered listing, newest last (created_at ASC); limit defaults to 100, max 500. */
  list(filter: TopicCandidateListFilter): Promise<TopicCandidateRecord[]>;
  /**
   * Conditional review transition out of an undecided status only; returns
   * the updated row, or null when the candidate is missing, already
   * terminal, or the transition is not permitted from its current status.
   */
  transitionReview(
    id: string,
    fromStatuses: TopicCandidateStatus[],
    toStatus: TopicCandidateStatus,
    updatedAt: string,
  ): Promise<TopicCandidateRecord | null>;
  /**
   * Conditional task association while the candidate is undecided; returns
   * the updated row, or null when missing or terminal.
   */
  associateTask(id: string, taskId: string | null, updatedAt: string): Promise<TopicCandidateRecord | null>;
  /** Appends one review-history entry; history rows are never updated. */
  appendReview(event: TopicCandidateReviewEvent): Promise<void>;
  /** History for one candidate, oldest first. */
  listReviews(candidateId: string): Promise<TopicCandidateReviewEvent[]>;
}

// Memory qualification contracts. Results are advisory and never create or
// modify canonical Memory.

/** Controlled qualification recommendations (preliminary — NOT dedup truth). */
export const QUALIFICATION_DECISIONS = [
  'new_memory_candidate', 'not_memory_worthy', 'possible_existing_knowledge',
] as const;
export type QualificationDecision = (typeof QUALIFICATION_DECISIONS)[number];

/** System-derived existing-knowledge context (lexical lookup, read-only). */
export interface RelatedMemoryRef {
  memoryId: string;
  title: string;
  summary: string;
}

/** One understood candidate submitted for qualification. Built ONLY by the
 * application from validated TopicCandidates; content is bounded. */
export interface QualificationCandidate {
  candidateId: string;
  title: string;
  summary: string;
  /** The composed knowledge statement (bounded analysis input). */
  content: string;
  tags: string[];
  /** Session project context used to scope existing-knowledge lookup. */
  projectId?: ProjectId | null;
  /** Exact source records supporting the reconstructed topic. */
  sourceRecordIds?: string[];
  /** Preliminary existing-knowledge context — never model-authored. */
  relatedMemories: RelatedMemoryRef[];
}

/** UNTRUSTED provider qualification for ONE candidate. Schema-validated app-side. */
export interface QualificationProposal {
  candidateId: unknown;
  decision: unknown;
  why?: unknown;
  reusableKnowledge?: unknown;
  evidence?: unknown;
  /** Advisory 0..1 self-assessment; clamped system-side (≤ AI_CONFIDENCE_CEILING). */
  confidence?: unknown;
}

/** Application-validated qualification. Ephemeral analysis — distinct from Memory. */
export interface QualificationEvaluation {
  candidateId: string;
  decision: QualificationDecision;
  why?: string;
  reusableKnowledge: string[];
  evidence: string[];
  /** System-derived existing-knowledge context carried through for the human. */
  relatedMemoryIds: string[];
  /** System-clamped advisory confidence; never human-authoritative. */
  confidence?: number;
}

export interface QualificationRejection {
  stage: 'schema';
  rule: string;
  detail: string;
  /** Present when the rejected proposal identified a candidate. */
  candidateId?: string;
}

export interface MemoryQualificationOutcome {
  evaluations: QualificationEvaluation[];
  rejected: QualificationRejection[];
  meta: { provider: string; model?: string; promptVersion: string; durationMs: number };
}

/**
 * Narrow port for memory-qualification providers (SessionUnderstandingPort
 * precedent). BATCHED: one call evaluates ALL submitted candidates. No I/O
 * beyond the model call; no persistence.
 */
export interface MemoryQualificationPort {
  readonly identity: { provider: string };
  qualifyCandidates(
    candidates: QualificationCandidate[],
    options: { promptVersion: string },
  ): Promise<{ proposals: QualificationProposal[]; meta: Omit<MemoryQualificationOutcome['meta'], 'durationMs'> & { durationMs: number } }>;
}

// Relationship analysis contracts. Results are advisory and never become
// canonical truth or a mutation trigger.

/** Controlled candidate-vs-corpus relationship vocabulary. */
export const RELATIONSHIP_ANALYSES = [
  'new', 'related', 'extends', 'duplicate', 'contradicts',
] as const;
export type RelationshipKind = (typeof RELATIONSHIP_ANALYSES)[number];

/** UNTRUSTED provider relationship for ONE candidate × ONE related memory. */
export interface RelationshipProposalEntry {
  relatedMemoryId: unknown;
  relationship: unknown;
  why?: unknown;
  evidence?: unknown;
  confidence?: unknown;
}

/** UNTRUSTED provider analysis for ONE candidate. Schema-validated app-side. */
export interface RelationshipProposal {
  candidateId: unknown;
  why?: unknown;
  relationships?: unknown;
  confidence?: unknown;
}

/** Application-validated relationship entry. Ephemeral analysis only. */
export interface RelationshipEvaluationEntry {
  relatedMemoryId: string;
  relationship: RelationshipKind;
  why?: string;
  evidence: string[];
  /** System-clamped advisory confidence; never human-authoritative. */
  confidence?: number;
}

/** Application-validated analysis for ONE candidate. */
export interface RelationshipEvaluation {
  candidateId: string;
  why?: string;
  relationships: RelationshipEvaluationEntry[];
  /** System-clamped advisory confidence; never human-authoritative. */
  confidence?: number;
}

export interface RelationshipRejection {
  stage: 'schema';
  rule: string;
  detail: string;
  candidateId?: string;
  relatedMemoryId?: string;
}

export interface MemoryRelationshipOutcome {
  evaluations: RelationshipEvaluation[];
  rejected: RelationshipRejection[];
  meta: { provider: string; model?: string; promptVersion: string; durationMs: number };
}

/**
 * Narrow port for relationship-analysis providers (SessionUnderstandingPort
 * precedent). BATCHED: one call analyzes ALL submitted candidates against
 * their bounded related-memory context. No I/O beyond the model call; no
 * persistence; no mutation.
 */
export interface MemoryRelationshipPort {
  readonly identity: { provider: string };
  analyzeRelationships(
    candidates: RelationshipAnalysisCandidate[],
    options: { promptVersion: string },
  ): Promise<{ proposals: RelationshipProposal[]; meta: Omit<MemoryRelationshipOutcome['meta'], 'durationMs'> & { durationMs: number } }>;
}

/** One understood candidate + its bounded canonical related-memory context. */
export interface RelationshipAnalysisCandidate {
  candidateId: string;
  title: string;
  summary: string;
  /** The composed knowledge statement (bounded analysis input). */
  content: string;
  tags: string[];
  /** Session project context used to scope canonical lookup. */
  projectId?: ProjectId | null;
  /** Exact source records supporting the reconstructed topic. */
  sourceRecordIds?: string[];
  /** System-derived CANONICAL related-memory context — never model-authored. */
  relatedMemories: RelatedMemoryRef[];
}
