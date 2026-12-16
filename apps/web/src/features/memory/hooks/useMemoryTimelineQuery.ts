import { useQuery } from '@tanstack/react-query';
import { fetchTimeline } from '../api/memoryApi';
import { memoryKeys } from './useMemoryGraphQuery';

export function useMemoryTimelineQuery() {
  return useQuery({
    queryKey: memoryKeys.timeline(),
    queryFn: fetchTimeline,
    staleTime: Infinity,
  });
}
