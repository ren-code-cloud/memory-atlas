import { useQuery } from '@tanstack/react-query';
import { fetchMemoryGraph } from '../api/memoryApi';

export const memoryKeys = {
  all: ['memories'] as const,
  graph: () => [...memoryKeys.all, 'graph'] as const,
  search: (query: string) => [...memoryKeys.all, 'search', query] as const,
  related: (id: string) => [...memoryKeys.all, 'related', id] as const,
  timeline: () => [...memoryKeys.all, 'timeline'] as const,
  evolution: (id: string | null) => [...memoryKeys.all, 'evolution', id] as const,
  graphSnapshot: (id: string | null) => [...memoryKeys.all, 'knowledge-graph', id] as const,
};

export function useMemoryGraphQuery() {
  return useQuery({
    queryKey: memoryKeys.graph(),
    queryFn: fetchMemoryGraph,
    staleTime: Infinity,
  });
}
