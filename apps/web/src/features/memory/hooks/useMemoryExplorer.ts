import { useMemo } from 'react';
import type { Memory } from '@/features/memory/model/types';
import type { MemoryGraphNode } from '@/features/memory/model/graph';
import { getRelatedMemories } from '../services/memoryService';
import { useMemoryGraphQuery } from './useMemoryGraphQuery';
import { useMemoryEvolutionQuery } from './useMemoryEvolutionQuery';
import { useMemoryKnowledgeGraphQuery } from './useMemoryKnowledgeGraphQuery';
import { useMemorySearch } from './useMemorySearch';
import { useMemorySelection } from './useMemorySelection';
import { useMemoryTimelineQuery } from './useMemoryTimelineQuery';

/**
 * Single state owner for the explorer screen: composes the data queries,
 * search, and selection into one view model so organisms stay presentational.
 */
export function useMemoryExplorer() {
  const graph = useMemoryGraphQuery();
  const timeline = useMemoryTimelineQuery();
  const selection = useMemorySelection();
  const search = useMemorySearch();
  /** Phase 13 evolution is advisory context for the selected Memory; never blocking. */
  const evolution = useMemoryEvolutionQuery(selection.selectedId);
  /** Phase 15 graph snapshot is advisory context for the selected Memory; never blocking. */
  const graphSnapshot = useMemoryKnowledgeGraphQuery(selection.selectedId);

  // Selection resolves against BOTH corpora (same backend data, same adapter)
  // so a selected memory stays resolvable even while the visualization graph
  // is loading or failed. Graph nodes win because they carry connection data.
  const memoriesById = useMemo(() => {
    const map = new Map<string, MemoryGraphNode>();
    for (const memory of timeline.data ?? []) {
      map.set(memory.id, { memory, degree: 0 });
    }
    for (const node of graph.data?.nodes ?? []) {
      map.set(node.memory.id, node);
    }
    return map;
  }, [graph.data, timeline.data]);

  const selectedMemory: Memory | null = selection.selectedId
    ? (memoriesById.get(selection.selectedId)?.memory ?? null)
    : null;

  const relatedMemories = useMemo(() => {
    if (!selectedMemory) return [];
    const byId = new Map<string, Memory>();
    for (const node of memoriesById.values()) byId.set(node.memory.id, node.memory);
    return getRelatedMemories(selectedMemory, byId);
  }, [selectedMemory, memoriesById]);

  const highlightedIds = useMemo(() => {
    if (!search.hasQuery) return null;
    return new Set(search.results.map((result) => result.memory.id));
  }, [search.hasQuery, search.results]);

  return {
    graph,
    timeline,
    search,
    selection,
    selectedMemory,
    relatedMemories,
    highlightedIds,
    evolution,
    graphSnapshot,
    resetView: () => {
      selection.clearSelection();
      search.setQuery('');
    },
  };
}
