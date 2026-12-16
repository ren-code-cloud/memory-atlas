import type { Memory } from '@/features/memory/model/types';
import type { MemoryGraph, MemorySearchResult } from '@/features/memory/model/graph';
import { apiFetch } from '@/lib/apiBase';
import {
  toViewGraph,
  toViewMemory,
  type BackendGraphEnvelope,
  type BackendMemory,
  type MemoryWithProvenance,
} from './adapter';
import {
  getRelatedMemories,
  sortTimeline,
} from '../services/memoryService';

/** Fetches and adapts canonical Memory data for the explorer. */

export async function fetchMemories(): Promise<MemoryWithProvenance[]> {
  const backend = await apiFetch<BackendMemory[]>('/api/memories');
  return backend.filter((entry) => entry.status === 'active').map(toViewMemory);
}

export async function fetchMemoryGraph(): Promise<MemoryGraph> {
  const payload = await apiFetch<BackendGraphEnvelope>('/api/graph');
  return toViewGraph(payload);
}

/** Search response mapping for the backend-owned hybrid search pipeline. */
export interface BackendSearchHit {
  memory: BackendMemory;
  score?: number;
  matchType?: MemorySearchResult['matchType'];
  similarity?: number;
  duplicateResultsCollapsed?: number;
}

export async function searchMemoryApi(query: string): Promise<MemorySearchResult[]> {
  const trimmed = query.trim();
  if (trimmed.length < 2) return [];
  const payload = await apiFetch<{ results: BackendSearchHit[] }>('/api/memories/search', {
    method: 'POST',
    body: JSON.stringify({ query: trimmed, limit: 8 }),
  });
  const seen = new Set<string>();
  return (payload.results ?? [])
    .map((hit) => ({
      memory: toViewMemory(hit.memory),
      // Accept the legacy similarity-only response shape.
      score: Math.max(0, hit.score ?? hit.similarity ?? 0),
      matchType: hit.matchType,
      similarity: hit.similarity,
      duplicateResultsCollapsed: hit.duplicateResultsCollapsed ?? 0,
    }))
    .filter((entry) => {
      if (seen.has(entry.memory.id)) return false;
      seen.add(entry.memory.id);
      return true;
    });
}

export async function fetchRelatedMemories(memoryId: string): Promise<Memory[]> {
  const memories = await fetchMemories();
  const memory = memories.find((entry) => entry.id === memoryId);
  if (!memory) throw new Error(`Unknown memory: ${memoryId}`);
  return getRelatedMemories(memory, new Map(memories.map((entry) => [entry.id, entry])));
}

export async function fetchTimeline(): Promise<Memory[]> {
  return sortTimeline(await fetchMemories());
}
