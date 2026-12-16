import { useQuery } from '@tanstack/react-query';
import { fetchMemoryEvolution } from '../api/evolutionApi';
import { memoryKeys } from './useMemoryGraphQuery';

/**
 * Read-only Phase 13 evolution for ONE selected Memory.
 *
 * The analysis is advisory: a failure here must never break Memory details,
 * so retries stay disabled and the error is surfaced honestly to the panel.
 */
export function useMemoryEvolutionQuery(memoryId: string | null) {
  return useQuery({
    queryKey: memoryKeys.evolution(memoryId),
    queryFn: () => fetchMemoryEvolution(memoryId as string),
    enabled: memoryId !== null,
    staleTime: 60_000,
    retry: false,
  });
}
