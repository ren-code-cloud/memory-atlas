import type { Memory } from '@/features/memory/model/types';
import type { MemoryGraph, MemorySearchResult } from '@/features/memory/model/graph';

function tokenize(value: string): string[] {
  return value
    .toLowerCase()
    .split(/[^a-z0-9]+/)
    .filter((token) => token.length > 1);
}

function scoreMemory(memory: Memory, tokens: string[]): number {
  const title = memory.title.toLowerCase();
  const summary = memory.summary.toLowerCase();
  const tags = memory.tags.map((tag) => tag.toLowerCase());
  let score = 0;

  for (const token of tokens) {
    if (title.includes(token)) score += 3;
    if (tags.some((tag) => tag.includes(token))) score += 2;
    if (summary.includes(token)) score += 1;
    if (memory.type.includes(token)) score += 1;
  }
  return score;
}

export function searchMemories(memories: Memory[], query: string): MemorySearchResult[] {
  const trimmed = query.trim();
  if (trimmed.length < 2) return [];

  const tokens = tokenize(trimmed);
  if (tokens.length === 0) return [];

  return memories
    .map<MemorySearchResult>((memory) => ({
      memory,
      score: scoreMemory(memory, tokens),
    }))
    .filter((result) => result.score > 0)
    .sort((a, b) => b.score - a.score || b.memory.date.localeCompare(a.memory.date))
    .slice(0, 5);
}

export function buildMemoryGraph(memories: Memory[]): MemoryGraph {
  const byId = new Map(memories.map((memory) => [memory.id, memory]));
  const nodes = memories.map((memory) => ({
    memory,
    degree: memory.connections.length,
  }));
  const nodeById = new Map(nodes.map((node) => [node.memory.id, node]));

  const edges: MemoryGraph['edges'] = [];
  const seen = new Set<string>();
  for (const memory of memories) {
    for (const connectedId of memory.connections) {
      const key = [memory.id, connectedId].sort().join('::');
      const target = nodeById.get(connectedId);
      if (!target || seen.has(key)) continue;
      seen.add(key);
      edges.push({ id: key, source: nodeById.get(memory.id)!, target });
    }
  }

  // Guard against dangling ids that would silently disappear from the graph.
  if (import.meta.env.DEV) {
    for (const memory of memories) {
      for (const id of memory.connections) {
        if (!byId.has(id)) console.warn(`[memory] unknown connection "${id}" on "${memory.id}"`);
      }
    }
  }

  return { nodes, edges };
}

export function getRelatedMemories(memory: Memory, allById: Map<string, Memory>): Memory[] {
  return memory.connections
    .map((id) => allById.get(id))
    .filter((value): value is Memory => value !== undefined);
}

export function sortTimeline(memories: Memory[]): Memory[] {
  return [...memories].sort((a, b) => b.date.localeCompare(a.date));
}
