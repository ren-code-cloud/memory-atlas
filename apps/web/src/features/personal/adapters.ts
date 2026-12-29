/**
 * Maps the standalone personal API DTOs into the explorer's existing view
 * model. The organs stay presentational and unchanged.
 */
import type {
  MemoryGraph,
  MemoryGraphEdge,
  MemoryGraphNode,
  MemorySearchResult,
} from '@/features/memory/model/graph';
import type { Memory, MemoryType } from '@/features/memory/model/types';
import type { GraphEnvelope, MemorySummary, SearchResult } from './types';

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
  convention: 'technical',
  procedure: 'technical',
  preference: 'technical',
  pattern: 'technical',
  reference: 'research',
};

function memoryType(knowledgeType: string): MemoryType {
  return TYPE_MAP[knowledgeType] ?? 'technical';
}

/** One calendar date from an ISO timestamp, without inventing a time zone. */
function calendarDate(timestamp: string): string {
  const instant = new Date(timestamp);
  if (Number.isNaN(instant.getTime())) return timestamp.slice(0, 10);
  const year = instant.getFullYear();
  const month = String(instant.getMonth() + 1).padStart(2, '0');
  const day = String(instant.getDate()).padStart(2, '0');
  return `${year}-${month}-${day}`;
}

export function toMemory(summary: MemorySummary, connections: string[] = []): Memory {
  return {
    id: summary.id,
    title: summary.title,
    type: memoryType(summary.knowledgeType),
    date: calendarDate(summary.createdAt),
    summary: summary.summary,
    tags: summary.tags,
    source: 'chat',
    projectId: summary.projectId,
    connections,
  };
}

/** Real graph from the personal `/graph` envelope. Preserves confirmed vs derived inferred distinction. */
export function toGraph(
  envelope: GraphEnvelope,
  originFilter: 'all' | 'confirmed' | 'inferred' = 'all',
): MemoryGraph {
  const seenPairs = new Set<string>();
  const originFiltered = envelope.relationships.filter((edge) => {
    if (edge.sourceMemoryId === edge.targetMemoryId) return false;
    const origin = edge.origin ?? 'confirmed';
    if (originFilter !== 'all' && origin !== originFilter) return false;
    const [a, b] =
      edge.sourceMemoryId <= edge.targetMemoryId
        ? [edge.sourceMemoryId, edge.targetMemoryId]
        : [edge.targetMemoryId, edge.sourceMemoryId];
    const dedupKey = `${origin}:${a}<->${b}:${edge.kind}`;
    if (seenPairs.has(dedupKey)) return false;
    seenPairs.add(dedupKey);
    return true;
  });

  const degree = new Map<string, number>();
  for (const edge of originFiltered) {
    degree.set(edge.sourceMemoryId, (degree.get(edge.sourceMemoryId) ?? 0) + 1);
    degree.set(edge.targetMemoryId, (degree.get(edge.targetMemoryId) ?? 0) + 1);
  }
  const nodes: MemoryGraphNode[] = envelope.memories.map((memory) => ({
    memory: toMemory(
      memory,
      originFiltered
        .filter(
          (edge) =>
            edge.sourceMemoryId === memory.id || edge.targetMemoryId === memory.id,
        )
        .map((edge) =>
          edge.sourceMemoryId === memory.id ? edge.targetMemoryId : edge.sourceMemoryId,
        ),
    ),
    degree: degree.get(memory.id) ?? 0,
  }));
  const byId = new Map(nodes.map((node) => [node.memory.id, node]));
  const edges: MemoryGraphEdge[] = [];
  for (const edge of originFiltered) {
    const source = byId.get(edge.sourceMemoryId);
    const target = byId.get(edge.targetMemoryId);
    if (!source || !target) continue;
    const origin = edge.origin ?? 'confirmed';
    edges.push({
      id: `${origin}:${edge.kind}:${edge.sourceMemoryId}->${edge.targetMemoryId}`,
      source,
      target,
      kind: edge.kind,
      origin,
      confidence: edge.confidence,
      explanation: edge.explanation,
      signals: edge.signals,
    });
  }
  return { nodes, edges };
}

/**
 * Search results for the existing search organism. The personal API returns
 * no relevance score, so none is invented; `score` stays 0 and is not shown.
 */
export function toSearchResults(results: SearchResult[]): MemorySearchResult[] {
  return results.map((result) => ({
    memory: {
      id: result.memory.id,
      title: result.memory.title,
      type: memoryType(result.memory.knowledgeType),
      date: calendarDate(result.memory.createdAt),
      summary: result.memory.summary,
      tags: result.memory.tags,
      source: 'chat',
      projectId: result.memory.projectId,
      connections: [],
    },
    score: 0,
    // Provenance passes through unchanged; no edges or scores invented.
    source: result.source,
  }));
}
