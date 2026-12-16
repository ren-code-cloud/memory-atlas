import { useCallback, useState } from 'react';

export interface UseMemorySelectionResult {
  selectedId: string | null;
  selectMemory: (id: string | null) => void;
  clearSelection: () => void;
}

export function useMemorySelection(): UseMemorySelectionResult {
  const [selectedId, setSelectedId] = useState<string | null>(null);

  const selectMemory = useCallback((id: string | null) => {
    setSelectedId(id);
  }, []);

  const clearSelection = useCallback(() => {
    setSelectedId(null);
  }, []);

  return { selectedId, selectMemory, clearSelection };
}
