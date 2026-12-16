import { useCallback, useState } from 'react';
import type { MemorySearchResult } from '@/features/memory/model/graph';
import { useDebouncedValue } from '@/hooks/useDebouncedValue';
import { useMemorySearchQuery } from './useMemorySearchQuery';

export interface UseMemorySearchResult {
  query: string;
  setQuery: (value: string) => void;
  isSearching: boolean;
  /** True when the last search request failed. */
  isError: boolean;
  /** Re-runs the current query. */
  retry: () => void;
  hasQuery: boolean;
  results: MemorySearchResult[];
}

export function useMemorySearch(): UseMemorySearchResult {
  const [query, setQuery] = useState('');
  const debounced = useDebouncedValue(query, 180);
  const search = useMemorySearchQuery(debounced);

  const handleSetQuery = useCallback((value: string) => {
    setQuery(value);
  }, []);

  return {
    query,
    setQuery: handleSetQuery,
    isSearching: search.isFetching,
    isError: search.isError,
    retry: search.refetch,
    hasQuery: query.trim().length >= 2,
    results: search.data ?? [],
  };
}
