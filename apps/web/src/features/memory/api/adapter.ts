/** Normalizes backend Memory payloads into the explorer view model. */
import type { Memory, MemoryType } from '../model/types';
import type { MemoryGraph, MemoryGraphEdge, MemoryGraphNode } from '../model/graph';

export interface BackendSourceRef {
  id?: string;
  kind: string;
  role: string;
  sessionId?: string;
  recordId?: string;
  externalRef?: string;
  excerpt?: string;
  note?: string;
}

export interface MemoryWithProvenance extends Memory {
  origin?: string;
  status?: string;
  confidence?: number;
  sources?: BackendSourceRef[];
}

const TYPE_MAP: Record<string, MemoryType> = {
  decision: 'decision',
  requirement: 'project',
  constraint: 'technical',
  problem: 'research',
  root_cause: 'research',
  solution: 'decision',
  lesson: 'learning',
  technical_knowledge: 'technical',
  unresolved_work: 'project',
};

/** Canonical Memory transport shape returned by the API. */
export interface BackendMemory {
  id: string;
  title: string;
  type: string;
  scope?: string;
  projectId?: string | null;
  featureIds?: string[];
  content?: string;
  importance?: string;
  confidence?: number;
  createdAt: string;
  updatedAt?: string;
  knowledgeEffectiveAt?: string;
  summary: string;
  tags: string[];
  status: string;
  origin: string;
  sources: BackendSourceRef[];
}

export function toViewMemory(backend: BackendMemory): MemoryWithProvenance {
  return {
    id: backend.id,
    title: backend.title,
    type: TYPE_MAP[backend.type] ?? 'technical',
    date: toLocalCalendarDate(backend.createdAt),
    summary: backend.summary,
    ...(typeof backend.content === 'string' ? { content: backend.content } : {}),
    tags: backend.tags ?? [],
    source: 'chat',
    projectId: backend.projectId ?? null,
    connections: [],
    origin: backend.origin,
    status: backend.status,
    ...(typeof backend.confidence === 'number' ? { confidence: backend.confidence } : {}),
    sources: backend.sources ?? [],
  };
}

interface BackendGraphEdge {
  sourceMemoryId: string;
  targetMemoryId: string;
}

/** Graph transport envelope returned by the API. */
export interface BackendGraphEnvelope {
  memories: BackendMemory[];
  relationships: BackendGraphEdge[];
}

/** Converts an ISO timestamp to the calendar date in the user's local timezone. */
function toLocalCalendarDate(isoTimestamp: string): string {
  const instant = new Date(isoTimestamp);
  if (Number.isNaN(instant.getTime())) return isoTimestamp.slice(0, 10);
  const year = instant.getFullYear();
  const month = String(instant.getMonth() + 1).padStart(2, '0');
  const day = String(instant.getDate()).padStart(2, '0');
  return `${year}-${month}-${day}`;
}

/** Converts the API relationship envelope into the explorer's graph model. */
export function toViewGraph(payload: BackendGraphEnvelope): MemoryGraph {
  const relationships = payload.relationships ?? [];
  const degreeById = new Map<string, number>();
  for (const edge of relationships) {
    degreeById.set(edge.sourceMemoryId, (degreeById.get(edge.sourceMemoryId) ?? 0) + 1);
    degreeById.set(edge.targetMemoryId, (degreeById.get(edge.targetMemoryId) ?? 0) + 1);
  }

  const nodes: MemoryGraphNode[] = (payload.memories ?? []).map((memory) => ({
    memory: toViewMemory(memory),
    degree: degreeById.get(memory.id) ?? 0,
  }));
  const byId = new Map(nodes.map((node) => [node.memory.id, node]));
  for (const node of nodes) {
    node.memory.connections = relationships
      .filter((edge) => edge.sourceMemoryId === node.memory.id || edge.targetMemoryId === node.memory.id)
      .map((edge) => (edge.sourceMemoryId === node.memory.id ? edge.targetMemoryId : edge.sourceMemoryId));
  }
  const edges: MemoryGraphEdge[] = [];
  for (const edge of relationships) {
    const source = byId.get(edge.sourceMemoryId);
    const target = byId.get(edge.targetMemoryId);
    if (!source || !target) continue;
    edges.push({ id: `${edge.sourceMemoryId}->${edge.targetMemoryId}`, source, target });
  }
  return { nodes, edges };
}
