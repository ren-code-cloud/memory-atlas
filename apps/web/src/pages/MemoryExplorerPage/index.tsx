import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { ActivityTimeline } from '@/components/organisms/ActivityTimeline/ActivityTimeline';
import { BrainControls } from '@/components/organisms/BrainControls/BrainControls';
import { BrainVisualization } from '@/components/organisms/BrainVisualization';
import { dispatchCameraAction } from '@/components/organisms/BrainVisualization/cameraBus';
import { GraphLegend } from '@/components/organisms/GraphLegend/GraphLegend';
import type { LegendEntry } from '@/components/organisms/GraphLegend/GraphLegend';
import { Header } from '@/components/organisms/Header/Header';
import { MemoryDetailsPanel } from '@/components/organisms/MemoryDetailsPanel/MemoryDetailsPanel';
import { SearchExperience } from '@/components/organisms/SearchExperience/SearchExperience';
import { Button } from '@/components/atoms/Button/Button';
import { MemoryExplorerTemplate } from '@/components/templates/MemoryExplorerTemplate/MemoryExplorerTemplate';
import { FeedInformationPage } from '@/features/archive';
import { describeGraphHint } from '@/features/memory/hooks/graphHint';
import { useMemoryExplorer } from '@/features/memory/hooks/useMemoryExplorer';
import { MEMORY_TYPES, type MemoryType } from '@/features/memory/model/types';
import { useIsCompactViewport } from '@/hooks/useMediaQuery';
import { useSearchFocusShortcut } from '@/hooks/useSearchFocusShortcut';

export function MemoryExplorerPage({ onOpenArchive }: { onOpenArchive?: () => void }) {
  const explorer = useMemoryExplorer();
  const searchInputRef = useRef<HTMLInputElement>(null);
  const timelineListRef = useRef<HTMLUListElement>(null);
  const [connectionsVisible, setConnectionsVisible] = useState(true);
  const [feedOpen, setFeedOpen] = useState(false);
  const isCompact = useIsCompactViewport();

  useSearchFocusShortcut(searchInputRef);

  // Escape closes the details panel unless the user is typing in a field.
  useEffect(() => {
    function onKeyDown(event: KeyboardEvent) {
      if (event.key !== 'Escape') return;
      const tag = document.activeElement?.tagName;
      if (tag === 'INPUT' || tag === 'TEXTAREA') return;
      explorer.selection.clearSelection();
    }
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [explorer.selection]);

  const { graph, timeline, search, selection, selectedMemory, relatedMemories, highlightedIds, evolution, graphSnapshot } =
    explorer;

  // The details panel reads evolution as a plain state model; the query stays
  // inside the explorer hook so organisms remain presentational. Re-analysis is
  // a standalone user-triggered refetch of the same deterministic endpoint —
  // the server regenerates from canonical evidence, so it cannot duplicate
  // history or mutate anything.
  const evolutionState = useMemo(() => {
    if (selection.selectedId === null) return { status: 'idle' as const };
    const reanalysis = {
      onReanalyze: () => {
        void evolution.refetch();
      },
      isReanalyzing: evolution.isFetching,
    };
    if (evolution.isLoading) return { status: 'loading' as const, ...reanalysis };
    if (evolution.isError || evolution.data === undefined) return { status: 'error' as const, ...reanalysis };
    return {
      status: 'ready' as const,
      data: evolution.data.evolution,
      ...(evolution.data.markdown !== undefined ? { markdown: evolution.data.markdown } : {}),
      ...reanalysis,
    };
  }, [selection.selectedId, evolution.isLoading, evolution.isError, evolution.data, evolution.isFetching, evolution.refetch]);

  // Phase 15 graph snapshot as a plain state model, mirroring evolution. The
  // seed-match guard is defense in depth: the query key already scopes data to
  // the selected memory, but a snapshot whose seeds do not include the current
  // selection is never presented as current — it renders as loading instead.
  const graphSnapshotState = useMemo(() => {
    if (selection.selectedId === null) return { status: 'idle' as const };
    const refresh = {
      onRetry: () => {
        void graphSnapshot.refetch();
      },
      isRetrying: graphSnapshot.isFetching,
    };
    if (graphSnapshot.isLoading) return { status: 'loading' as const, ...refresh };
    if (graphSnapshot.isError || graphSnapshot.data === undefined) return { status: 'error' as const, ...refresh };
    if (!graphSnapshot.data.seedIds.includes(selection.selectedId)) {
      return { status: 'loading' as const, ...refresh };
    }
    return {
      status: 'ready' as const,
      data: graphSnapshot.data,
      ...refresh,
    };
  }, [selection.selectedId, graphSnapshot.isLoading, graphSnapshot.isError, graphSnapshot.data, graphSnapshot.isFetching, graphSnapshot.refetch]);

  // List-driven selections (Recent, search, related) also ease the camera to
  // the node; canvas clicks never move the camera (the user is already there).
  const selectFromList = useCallback(
    (id: string) => {
      selection.selectMemory(id);
      dispatchCameraAction('focus', id);
    },
    [selection],
  );

  const hint = describeGraphHint({
    data: graph.data ?? null,
    isLoading: graph.isLoading,
    isError: graph.isError,
    isFetching: graph.isFetching,
    errorMessage: graph.error instanceof Error ? graph.error.message : null,
  });

  // Real per-type counts from the loaded graph — never fabricated.
  const legendEntries = useMemo<LegendEntry[]>(() => {
    const counts = new Map<MemoryType, number>();
    for (const node of graph.data?.nodes ?? []) {
      counts.set(node.memory.type, (counts.get(node.memory.type) ?? 0) + 1);
    }
    return MEMORY_TYPES.filter((type) => counts.has(type)).map((type) => ({
      type,
      count: counts.get(type)!,
    }));
  }, [graph.data]);

  // Search starting points are REAL memory titles from the corpus.
  const searchSuggestions = useMemo(() => {
    const seen = new Set<string>();
    const titles: string[] = [];
    for (const memory of timeline.data ?? []) {
      const title = memory.title.trim();
      const key = title.toLowerCase();
      if (title.length < 8 || seen.has(key)) continue;
      seen.add(key);
      titles.push(title.length > 46 ? `${title.slice(0, 44)}…` : title);
      if (titles.length === 4) break;
    }
    return titles;
  }, [timeline.data]);

  return (
    <>
    <MemoryExplorerTemplate
      header={
        <Header
          hasSelection={selection.selectedId !== null}
          onExplore={explorer.resetView}
          onTimeline={() => timelineListRef.current?.focus()}
          connectionsVisible={connectionsVisible}
          onToggleConnections={() => setConnectionsVisible((visible) => !visible)}
          onOpenSearch={() => searchInputRef.current?.focus()}
          onOpenArchive={onOpenArchive}
          onFeed={() => setFeedOpen(true)}
        />
      }
      brain={
        <BrainVisualization
          graph={graph.data ?? null}
          isLoading={graph.isLoading}
          selectedId={selection.selectedId}
          highlightedIds={highlightedIds}
          connectionsVisible={connectionsVisible}
          onSelect={selection.selectMemory}
          compact={isCompact}
        />
      }
      search={
        <SearchExperience
          query={search.query}
          onQueryChange={search.setQuery}
          results={search.results}
          isSearching={search.isSearching}
          isError={search.isError}
          onRetry={search.retry}
          hasQuery={search.hasQuery}
          inputRef={searchInputRef}
          onSelectMemory={selectFromList}
          suggestions={searchSuggestions}
        />
      }
      legend={
        <GraphLegend
          entries={legendEntries}
          totalMemories={graph.data?.nodes.length ?? 0}
          totalConnections={graph.data?.edges.length ?? 0}
        />
      }
      controls={<BrainControls hasSelection={selection.selectedId !== null} />}
      timeline={
        <ActivityTimeline
          ref={timelineListRef}
          entries={timeline.data ?? []}
          selectedId={selection.selectedId}
          onSelect={selectFromList}
          orientation={isCompact ? 'horizontal' : 'vertical'}
        />
      }
      details={
        <MemoryDetailsPanel
          memory={selectedMemory}
          related={relatedMemories}
          onSelectRelated={selectFromList}
          onFocusMemory={(id) => dispatchCameraAction('focus', id)}
          onClose={() => selection.clearSelection()}
          evolution={evolutionState}
          graphSnapshot={graphSnapshotState}
        />
      }
      hint={
        hint.kind === 'error' ? (
          <p>
            {hint.text}{' '}
            <Button variant="quiet" onClick={() => graph.refetch()}>
              Retry
            </Button>
          </p>
        ) : (
          <p>{hint.text}</p>
        )
      }
    />
    {feedOpen && <FeedInformationPage onBack={() => setFeedOpen(false)} />}
    </>
  );
}
