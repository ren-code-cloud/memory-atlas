import { useQuery } from '@tanstack/react-query';
import { fetchKnowledgeGraphSnapshot } from '../api/knowledgeGraphApi';
import { memoryKeys } from './useMemoryGraphQuery';

/**
 * Read-only Phase 15 graph snapshot for ONE selected Memory.
 *
 * The snapshot is advisory derived intelligence: a failure here must never
 * break Memory details, so retries stay disabled and the error is surfaced
 * honestly to the panel. The query key carries the memory id, so a selection
 * change never shows another memory's snapshot.
 */
export function useMemoryKnowledgeGraphQuery(memoryId: string | null) {
  return useQuery({
    queryKey: memoryKeys.graphSnapshot(memoryId),
    queryFn: () => fetchKnowledgeGraphSnapshot(memoryId as string),
    enabled: memoryId !== null,
    staleTime: 60_000,
    retry: false,
  });
}
