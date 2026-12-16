import type { Memory } from './types';

export interface MemorySearchResult {
  memory: Memory;
  /** Backend hybrid score. */
  score: number;
  /** Optional match category for compatibility with older responses. */
  matchType?: 'exact' | 'lexical' | 'semantic' | 'hybrid';
  /** Optional semantic similarity. */
  similarity?: number;
  /** Number of duplicate results collapsed by the backend. */
  duplicateResultsCollapsed?: number;
}

export interface MemoryGraph {
  nodes: MemoryGraphNode[];
  edges: MemoryGraphEdge[];
}

export interface MemoryGraphNode {
  memory: Memory;
  degree: number;
}

export interface MemoryGraphEdge {
  id: string;
  source: MemoryGraphNode;
  target: MemoryGraphNode;
}

export interface TimelineEntry {
  memory: Memory;
}
