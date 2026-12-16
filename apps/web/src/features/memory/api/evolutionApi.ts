/** Phase 13 evolution transport for the memory-explorer details surface. */
import { apiFetch } from '@/lib/apiBase';
import type { KnowledgeEvolutionResultView } from '@/features/archive';

export interface MemoryEvolutionPayload {
  evolution: KnowledgeEvolutionResultView;
  /** Application-rendered Markdown (server-authored, never provider-authored). */
  markdown?: string;
}

export async function fetchMemoryEvolution(memoryId: string): Promise<MemoryEvolutionPayload> {
  const payload = await apiFetch<KnowledgeEvolutionResultView & { markdown?: string }>(
    `/api/memories/${memoryId}/evolution`,
  );
  const { markdown, ...evolution } = payload;
  return { evolution, ...(markdown !== undefined ? { markdown } : {}) };
}
