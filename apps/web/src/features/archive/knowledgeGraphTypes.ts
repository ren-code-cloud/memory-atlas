/** Phase 15 knowledge graph view types. */

export type GraphEpistemicStatusView = 'observed' | 'derived' | 'inferred' | 'unknown' | 'conflicted';
export type GraphEdgeOriginView = 'stored_relationship' | 'evolution' | 'provenance' | 'derived';

export interface KnowledgeGraphNodeView {
  id: string;
  nodeType: 'memory' | 'session';
  title: string;
  summary: string;
  status?: 'active' | 'superseded' | 'invalidated' | 'archived';
  projectId: string | null;
  corpus?: 'canonical' | 'fixture';
  startedAt?: string;
  provenance: { sourceCount: number; sessionIds: string[] };
}

export interface KnowledgeGraphEdgeView {
  id: string;
  fromId: string;
  toId: string;
  edgeType: string;
  origin: GraphEdgeOriginView;
  /** Asserting origin of the stored Phase 8 relationship row (when a stored edge). */
  relationshipOrigin?: string;
  direction: 'directional' | 'symmetric';
  epistemicStatus: GraphEpistemicStatusView;
  explanation: string;
  evidence: Array<{ kind: string; id: string; detail: string }>;
  confidence?: number;
  observedAt?: string;
}

export interface KnowledgeGraphPathView {
  toId: string;
  depth: number;
  steps: Array<{ edgeId: string; edgeType: string; origin: GraphEdgeOriginView; explanation: string }>;
  summary: string;
}

export interface KnowledgeGraphSnapshotView {
  generatedAt: string;
  seedIds: string[];
  scope: { projectId: string | null; corpus: 'canonical' | 'fixture' | 'all' };
  traversal: {
    seedIds: string[];
    nodes: KnowledgeGraphNodeView[];
    edges: KnowledgeGraphEdgeView[];
    paths: KnowledgeGraphPathView[];
    depth: number;
    omittedNodes: number;
    truncated: boolean;
    limits: { maxDepth: number; maxNodes: number; maxEdges: number; maxPaths: number };
    epistemicStatus: GraphEpistemicStatusView;
  };
  lineage: Array<{
    rootMemoryId: string | null;
    currentNodeId: string | null;
    transitions: Array<{ fromId: string; toId: string | null; transition: string; edgeId: string; explanation: string }>;
    conflicts: string[];
    ambiguousRoot: boolean;
    epistemicStatus: GraphEpistemicStatusView;
  }>;
  contradictions: {
    nodes: KnowledgeGraphNodeView[];
    conflictEdges: KnowledgeGraphEdgeView[];
    unresolvedCount: number;
    projects: string[];
    propagation: 'direct_only';
    explanation: string;
  };
  clusters: Array<{
    clusterId: string;
    label: string;
    members: string[];
    signals: Array<{ signal: string; detail: string; memberIds: string[] }>;
    epistemicStatus: GraphEpistemicStatusView;
  }>;
  dependencies: Array<{
    fromId: string;
    toId: string;
    evidenceKind: string;
    evidence: string[];
    epistemicStatus: GraphEpistemicStatusView;
    explanation: string;
  }>;
  patterns: Array<{
    patternId: string;
    shape: string[];
    memberIds: string[];
    epistemicStatus: GraphEpistemicStatusView;
    explanation: string;
    occurrences: number;
  }>;
  statistics: {
    seedCount: number;
    nodesVisited: number;
    edgesVisited: number;
    pathCount: number;
    omittedNodes: number;
    queries: number;
  };
  limits: { maxDepth: number; maxNodes: number; maxEdges: number; maxPaths: number };
  governance: string;
}
