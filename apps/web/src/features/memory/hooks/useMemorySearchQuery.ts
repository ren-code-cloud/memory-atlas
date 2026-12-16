import { useQuery } from '@tanstack/react-query';
import { searchMemoryApi } from '../api/memoryApi';
import { memoryKeys } from './useMemoryGraphQuery';

const MIN_QUERY_LENGTH = 2;

export function useMemorySearchQuery(query: string) {
  const trimmed = query.trim();
  const enabled = trimmed.length >= MIN_QUERY_LENGTH;

  return useQuery({
    queryKey: memoryKeys.search(trimmed.toLowerCase()),
    queryFn: () => searchMemoryApi(trimmed),
    enabled,
    staleTime: 30_000,
  });
}
