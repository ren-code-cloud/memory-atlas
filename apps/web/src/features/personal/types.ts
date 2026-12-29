/** Typed transport shapes for the standalone personal REST API (MVP-02B/C). */

export type RepositoryStatus =
  | 'not_provisioned'
  | 'provisioning'
  | 'ready'
  | 'provisioning_failed';

export interface RepositoryView {
  status: RepositoryStatus;
}

export const KNOWLEDGE_TYPES = [
  'decision',
  'requirement',
  'constraint',
  'problem',
  'root_cause',
  'solution',
  'lesson',
  'technical_knowledge',
  'unresolved_work',
  'convention',
  'procedure',
  'preference',
  'pattern',
  'reference',
] as const;

export type KnowledgeType = (typeof KNOWLEDGE_TYPES)[number];

export const IMPORTANCE_LEVELS = ['critical', 'high', 'medium', 'low'] as const;

export type Importance = (typeof IMPORTANCE_LEVELS)[number];

export type MemoryScope = 'project' | 'workspace';

export interface RelationshipView {
  targetMemoryId: string;
  kind: string;
  note: string | null;
}

export interface MemorySummary {
  id: string;
  title: string;
  summary: string;
  knowledgeType: KnowledgeType;
  importance: Importance;
  confidence: number;
  tags: string[];
  featureIds: string[];
  scope: MemoryScope;
  projectId: string | null;
  lifecycle: string;
  revision: number;
  createdAt: string;
  updatedAt: string;
  origin: string;
}

export interface MemoryDetail extends MemorySummary {
  content: string;
  /** Opaque optimistic-concurrency token required by edit, archive, restore. */
  integrity: string;
  relationships: RelationshipView[];
}

export interface ListEnvelope {
  items: MemorySummary[];
  nextCursor: string | null;
}

export type RelationshipOrigin = 'all' | 'confirmed' | 'inferred';

export interface GraphEdge {
  sourceMemoryId: string;
  targetMemoryId: string;
  kind: string;
  origin?: 'confirmed' | 'inferred';
  confidence?: number;
  explanation?: string;
  signals?: string[];
}

export interface GraphMeta {
  confirmedCount: number;
  inferredCount: number;
  semanticEmbeddingsUsed: boolean;
  bounded: boolean;
}

export interface GraphEnvelope {
  memories: MemorySummary[];
  relationships: GraphEdge[];
  truncated: boolean;
  meta?: GraphMeta;
}

export interface SearchMemory {
  id: string;
  title: string;
  summary: string;
  knowledgeType: KnowledgeType;
  importance: Importance;
  tags: string[];
  projectId: string | null;
  revision: number;
  createdAt: string;
}

export type SearchMode = 'keyword' | 'semantic' | 'hybrid';

export type SearchSource = 'keyword' | 'semantic' | 'both';

export interface SearchResult {
  memory: SearchMemory;
  snippet: string;
  /** Which retrieval leg produced this hit. No score is ever sent. */
  source?: SearchSource;
}

export interface SearchEnvelope {
  results: SearchResult[];
  /** Mode actually served; a degraded hybrid answers 'keyword'. */
  mode?: SearchMode;
  semanticAvailable?: boolean;
  degraded?: boolean;
}

export interface VectorJobCounts {
  pending: number;
  running: number;
  succeeded: number;
  failed_retryable: number;
  dead_letter: number;
  superseded: number;
  purged: number;
}

export type IndexReadiness =
  | 'ready'
  | 'recovering'
  | 'degraded'
  | 'uninitialized';

export interface IndexReport {
  installed: boolean;
  formatVersion: number | null;
  documents: number;
  indexed: number;
  updated?: number;
  removed: number;
  stale: number;
  invalid: number;
  integrity: boolean;
  recovering?: boolean;
  readiness?: IndexReadiness;
  vectorJobs?: VectorJobCounts | null;
  semanticAvailable: boolean;
}

export interface RelationshipInput {
  targetMemoryId: string;
  kind: string;
  note?: string | null;
}

export interface DraftInput {
  title: string;
  summary: string;
  content: string;
  knowledgeType: KnowledgeType;
  importance: Importance;
  confidence?: number;
  tags?: string[];
  featureIds?: string[];
  relationships?: RelationshipInput[];
  evidence?: 'unknown' | 'proposed' | 'attempted' | 'reported_success';
}

export interface CreateRequest {
  projectId?: string | null;
  draft: DraftInput;
}

export interface EditRequest {
  expectedIntegrity: string;
  draft: DraftInput;
}

export interface ArchiveRequest {
  expectedIntegrity: string;
}

export interface RestoreRequest {
  expectedIntegrity: string;
  revision: number;
}

export type ProposalState = 'prepared' | 'presented' | 'decided' | 'published';

export interface ProposalView {
  token: string;
  state: ProposalState;
  action: 'approve' | 'reject' | null;
  memory: string;
  title: string;
  summary: string;
  content: string;
  knowledgeType: KnowledgeType;
  importance: Importance;
  tags: string[];
  lifecycle: string;
  revision: number;
  publishedRevision: number | null;
}

export interface PresentResponse {
  token: string;
  action: 'approve' | 'reject';
  presentation: string;
  expires: number;
}

export interface DecideResponse {
  token: string;
  decision: 'approve' | 'reject';
  operation: string;
}

export interface SavedResponse {
  memory: string;
  revision: number;
}

export interface SearchRequest {
  query: string;
  /** Optional retrieval mode. Absent means keyword. */
  mode?: SearchMode;
  limit?: number;
  workspace?: string | null;
  projectId?: string | null;
  includeShared?: boolean;
  knowledgeType?: string | null;
  importance?: string | null;
  tags?: string[];
}

export interface ListParams {
  limit?: number;
  cursor?: string | null;
  projectId?: string | null;
  scope?: MemoryScope | null;
}

export interface GraphParams {
  projectId?: string | null;
  scope?: MemoryScope | null;
  includeInferred?: boolean;
  relationshipOrigin?: RelationshipOrigin;
}

export type AgentProposalStatus = 'pending' | 'adopted' | 'discarded';

export interface AgentProposalView {
  token: string;
  integrationId: string;
  sourcePlatform: string | null;
  status: AgentProposalStatus;
  projectId: string | null;
  title: string;
  summary: string;
  content: string;
  knowledgeType: KnowledgeType;
  importance: Importance;
  tags: string[];
  createdAt: string;
}

export interface AgentProposalListEnvelope {
  pendingCount: number;
  items: AgentProposalView[];
}

export interface AdoptAgentProposalRequest {
  title?: string;
  summary?: string;
  content?: string;
  knowledgeType?: KnowledgeType;
  importance?: Importance;
  projectId?: string | null;
  tags?: string[];
}

export interface AgentProposalDiscardResponse {
  token: string;
  status: 'discarded';
}

export interface ProjectView {
  projectId: string;
  displayName: string;
  description: string;
  sharedScope: boolean;
  workspacePaths: string[];
  memoryCount: number;
  registered: boolean;
  createdAt: string | null;
  updatedAt: string | null;
}

export interface ProjectListEnvelope {
  items: ProjectView[];
}

export interface UpsertProjectRequest {
  projectId: string;
  displayName: string;
  description?: string;
  sharedScope?: boolean;
}
