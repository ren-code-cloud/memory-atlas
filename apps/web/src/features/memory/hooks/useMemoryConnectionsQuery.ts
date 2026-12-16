import { useQuery } from '@tanstack/react-query';
import { fetchRelatedMemories } from '../api/memoryApi';
import { memoryKeys } from './useMemoryGraphQuery';

export function useMemoryConnectionsQuery(memoryId: string | null) {
  return useQuery({
    queryKey: memoryKeys.related(memoryId ?? 'none'),
    queryFn: () => fetchRelatedMemories(memoryId as string),
    enabled: memoryId !== null,
    staleTime: Infinity,
  });
}
