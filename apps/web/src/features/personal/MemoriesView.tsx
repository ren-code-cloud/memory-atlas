import { MemoryLinks } from './MemoryLinks';
import ui from './Library.module.css';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { CloseIcon } from '@/components/icons/icons';
import { useAuth } from '@/features/auth';
import { ActivityTimeline } from '@/components/organisms/ActivityTimeline/ActivityTimeline';
import { BrainControls } from '@/components/organisms/BrainControls/BrainControls';
import { BrainVisualization } from '@/components/organisms/BrainVisualization';
import { GraphLegend, type LegendEntry } from '@/components/organisms/GraphLegend/GraphLegend';
import { SearchExperience } from '@/components/organisms/SearchExperience/SearchExperience';
import { Button } from '@/components/atoms/Button/Button';
import { MemoryExplorerTemplate } from '@/components/templates/MemoryExplorerTemplate/MemoryExplorerTemplate';
import { MarkdownView } from '@/features/archive/markdown';
import { MEMORY_TYPES, type MemoryType } from '@/features/memory/model/types';
import { useIsCompactViewport } from '@/hooks/useMediaQuery';
import { useSearchFocusShortcut } from '@/hooks/useSearchFocusShortcut';
import { addArchiveEntry } from './archiveLog';
import { toGraph, toMemory, toSearchResults } from './adapters';
import { describePersonalError } from './api';
import { ApprovalDialog } from './ApprovalDialog';
import { MemoryForm } from './MemoryForm';
import {
  loadMemoriesDisplayPrefs,
  MemoriesMenu,
  memoriesDisplayStorageKey,
  saveMemoriesDisplayPrefs,
  type MemoriesDisplayPrefs,
} from './MemoriesMenu';
import {
  useArchiveProposal,
  useGraphQuery,
  useHistoryQuery,
  useMemoriesQuery,
  useMemoryQuery,
  useRestoreProposal,
  useSearchQuery,
} from './queries';
import { RequireRepository } from './RequireRepository';
import type {
  MemoryDetail,
  MemoryScope,
  ProposalView,
  RelationshipOrigin,
  SavedResponse,
} from './types';
import styles from './personal.module.css';

interface MemoriesViewProps {
  initialMemoryId: string | null;
  onOpenArchive: () => void;
}

export function MemoriesView(props: MemoriesViewProps) {
  return (
    <div className={styles.lockedRegion}>
      <RequireRepository>
        <MemoriesBody {...props} />
      </RequireRepository>
    </div>
  );
}

function MemoriesBody({ initialMemoryId }: MemoriesViewProps) {
  const [projectId, setProjectId] = useState('');
  const [scope, setScope] = useState<'' | MemoryScope>('');
  const [relationshipOrigin, setRelationshipOrigin] = useState<RelationshipOrigin>('all');
  const [selectedId, setSelectedId] = useState<string | null>(initialMemoryId);
  const [searchText, setSearchText] = useState('');

  // Display preferences are the only persisted Memories state, scoped by
  // principal. Project, scope, search and selection stay session-only.
  const { state: authState } = useAuth();
  const principalId =
    authState.status === 'authenticated' ? authState.principal.principalId : null;
  const prefsKey = memoriesDisplayStorageKey(principalId);
  const [prefs, setPrefs] = useState<MemoriesDisplayPrefs>(() =>
    loadMemoriesDisplayPrefs(prefsKey),
  );
  const [loadedPrefsKey, setLoadedPrefsKey] = useState(prefsKey);
  if (prefsKey !== loadedPrefsKey) {
    setLoadedPrefsKey(prefsKey);
    setPrefs(loadMemoriesDisplayPrefs(prefsKey));
  }
  const persistPrefsKeyRef = useRef<string | null>(null);
  useEffect(() => {
    if (persistPrefsKeyRef.current !== prefsKey) {
      persistPrefsKeyRef.current = prefsKey;
      return;
    }
    saveMemoriesDisplayPrefs(prefsKey, prefs);
  }, [prefsKey, prefs]);
  const updatePrefs = useCallback((patch: Partial<MemoriesDisplayPrefs>) => {
    setPrefs((previous) => ({ ...previous, ...patch }));
  }, []);
  const compact = useIsCompactViewport();
  const [reading, setReading] = useState(Boolean(initialMemoryId));
  const view = reading && compact ? 'list' : prefs.view;
  const inspecting = view === 'map' && reading && !!selectedId;
  const [visitedMap, setVisitedMap] = useState(view === 'map');
  const [trail, setTrail] = useState<Array<{ id: string; top: number }>>([]);
  const reader = useRef<HTMLElement>(null);
  const listSearch = useRef<HTMLInputElement>(null);
  const [filter, setFilter] = useState('');
  const switchView = (next: MemoriesDisplayPrefs['view']) => {
    setReading(false);
    if (next === 'map') setVisitedMap(true);
    updatePrefs({ view: next });
  };
  const restoreTop = useRef(0);
  const openMemory = useCallback((id: string) => {
    setTrail([]);
    restoreTop.current = 0;
    setSelectedId(id);
    setReading(true);
  }, []);

  const rows = useRef<HTMLDivElement>(null);
  const connectionsVisible = prefs.connectionsVisible;

  // The shell owns the header slot placement; this body owns what goes in it.
  const [searchSlot, setSearchSlot] = useState<Element | null>(null);
  const [headerSlot, setHeaderSlot] = useState<Element | null>(null);
  useEffect(() => {
    setSearchSlot(document.getElementById('memories-search'));
    setHeaderSlot(document.getElementById('memories-header-actions'));
  }, []);
  // Hide filter chips while search is focused so they never sit under its
  // results dropdown.
  const [searchActive, setSearchActive] = useState(false);
  const [fullDetails, setFullDetails] = useState(false);
  const [form, setForm] = useState<
    { mode: 'create' } | { mode: 'edit'; detail: MemoryDetail } | null
  >(null);
  const [approval, setApproval] = useState<ProposalView | null>(null);
  const [historyRevision, setHistoryRevision] = useState<number | null>(null);
  const searchInputRef = useRef<HTMLInputElement>(null);
  useSearchFocusShortcut(!compact || view === 'map' ? searchInputRef : listSearch);

  useEffect(() => {
    if (initialMemoryId) openMemory(initialMemoryId);
  }, [initialMemoryId, openMemory]);

  useEffect(() => {
    setHistoryRevision(null);
    setFullDetails(false);
  }, [selectedId]);

  const filters = { projectId: projectId.trim() || null, scope: scope || null };
  const list = useMemoriesQuery({ limit: 100, ...filters });
  const graphQuery = useGraphQuery({ ...filters, relationshipOrigin });
  const graph = useMemo(
    () => (graphQuery.data ? toGraph(graphQuery.data, relationshipOrigin) : null),
    [graphQuery.data, relationshipOrigin],
  );
  const searchEnabled = searchText.trim().length >= 2;
  const search = useSearchQuery({ query: searchText, limit: 8 }, searchEnabled);
  const results = useMemo(
    () => (search.data ? toSearchResults(search.data.results) : []),
    [search.data],
  );
  const detail = useMemoryQuery(selectedId);
  const history = useHistoryQuery(selectedId, historyRevision);
  const archive = useArchiveProposal(selectedId ?? '');
  const restore = useRestoreProposal(selectedId ?? '');

  const timeline = useMemo(
    () => (list.data?.items ?? []).map((item) => toMemory(item)),
    [list.data],
  );

  const selectedMemory = useMemo(() => {
    if (selectedId === null) return null;
    return (
      graph?.nodes.find((node) => node.memory.id === selectedId)?.memory ??
      timeline.find((memory) => memory.id === selectedId) ??
      null
    );
  }, [graph, timeline, selectedId]);

  const legendEntries = useMemo<LegendEntry[]>(() => {
    const counts = new Map<MemoryType, number>();
    for (const node of graph?.nodes ?? []) {
      counts.set(node.memory.type, (counts.get(node.memory.type) ?? 0) + 1);
    }
    return MEMORY_TYPES.filter((type) => counts.has(type)).map((type) => ({
      type,
      count: counts.get(type)!,
    }));
  }, [graph]);

  const highlightedIds = useMemo(() => {
    if (!searchEnabled) return null;
    return new Set(results.map((result) => result.memory.id));
  }, [searchEnabled, results]);

  const archiveSelected = useCallback(() => {
    if (!detail.data) return;
    archive.mutate(
      { expectedIntegrity: detail.data.integrity },
      {
        onSuccess: (proposal) => setApproval(proposal),
        // A stale view is the common conflict. Refresh the read model so the
        // next attempt uses the current head. The mutation is never retried.
        onError: () => void detail.refetch(),
      },
    );
  }, [archive, detail]);

  const onPublished = useCallback(
    (saved: SavedResponse) => {
      if (approval && approval.lifecycle === 'archived') {
        addArchiveEntry({
          id: saved.memory,
          title: approval.title,
          revision: saved.revision,
          archivedAt: new Date().toISOString(),
        });
        setSelectedId(null);
        setReading(false);
      }
    },
    [approval],
  );

  const disconnected = list.isError || graphQuery.isError;
  const empty = list.data !== undefined && timeline.length === 0 && !graph?.nodes.length;

  const activeFilterCount =
    (filters.projectId ? 1 : 0) + (scope ? 1 : 0) + (relationshipOrigin !== 'all' ? 1 : 0);
  const filterChips =
    activeFilterCount > 0 ? (
      <div className={styles.filterChips} role="group" aria-label="Active filters">
        {filters.projectId && (
          <span className={styles.filterChip}>
            <span className={styles.filterChipText}>{filters.projectId}</span>
            <button
              type="button"
              className={styles.filterChipRemove}
              aria-label="Remove project filter"
              onClick={() => setProjectId('')}
            >
              <CloseIcon size={12} />
            </button>
          </span>
        )}
        {scope && (
          <span className={styles.filterChip}>
            <span className={styles.filterChipText}>Scope: {scope}</span>
            <button
              type="button"
              className={styles.filterChipRemove}
              aria-label="Remove scope filter"
              onClick={() => setScope('')}
            >
              <CloseIcon size={12} />
            </button>
          </span>
        )}
        {relationshipOrigin !== 'all' && (
          <span className={styles.filterChip}>
            <span className={styles.filterChipText}>
              Links: {relationshipOrigin === 'confirmed' ? 'confirmed only' : 'inferred only'}
            </span>
            <button
              type="button"
              className={styles.filterChipRemove}
              aria-label="Reset relationship filter"
              onClick={() => setRelationshipOrigin('all')}
            >
              <CloseIcon size={12} />
            </button>
          </span>
        )}
        <button
          type="button"
          className={styles.clearFilters}
          onClick={() => {
            setProjectId('');
            setScope('');
            setRelationshipOrigin('all');
          }}
        >
          Clear all filters
        </button>
      </div>
    ) : null;

  const catalog = useMemo(() => {
    const items = new Map(timeline.map((memory) => [memory.id, memory]));
    for (const node of graph?.nodes ?? []) {
      if (!items.has(node.memory.id)) items.set(node.memory.id, node.memory);
    }
    return [...items.values()].sort((a, b) => b.date.localeCompare(a.date));
  }, [timeline, graph]);
  const visible = useMemo(() => {
    const query = filter.trim().toLowerCase();
    return catalog.filter((item) => item.title.toLowerCase().includes(query));
  }, [catalog, filter]);

  useEffect(() => {
    if (!selectedId) return;
    if ((view === 'list' || inspecting) && detail.data) {
      reader.current?.focus({ preventScroll: true });
      if (reader.current) reader.current.scrollTop = restoreTop.current;
      restoreTop.current = 0;
    }
    const row = rows.current?.querySelector('[aria-current="true"]');
    row?.scrollIntoView?.({ block: 'nearest' });
  }, [selectedId, view, inspecting, !!detail.data]);

  const browser = (
    <section className={ui.index} aria-labelledby="memory-list-title">
      <div className={ui.count}>
        <h2 id="memory-list-title">All memories</h2>
        <span role="status">
          {filter ? visible.length + ' / ' : ''}
          {catalog.length}
          {graphQuery.data?.truncated ? '+' : ''}
        </span>
      </div>
      <input
        ref={listSearch}
        type="search"
        aria-label="Filter loaded memories"
        placeholder="Filter memories…"
        value={filter}
        onChange={(e) => setFilter(e.target.value)}
      />
      {empty && <p>No memories yet.</p>}
      {!empty && list.data && !visible.length && <p>No matching titles.</p>}
      <div className={ui.rows} ref={rows}>
        {visible.map((memory) => (
          <div key={memory.id}>
            <button
              aria-current={selectedId === memory.id}
              title={memory.title}
              onClick={() => {
                if (
                  view === 'list' ||
                  inspecting ||
                  selectedId === memory.id ||
                  !graph?.nodes.some((node) => node.memory.id === memory.id)
                )
                  openMemory(memory.id);
                else setSelectedId(memory.id);
              }}
            >
              <svg
                width="16"
                height="16"
                viewBox="0 0 16 16"
                fill="none"
                stroke="currentColor"
                aria-hidden="true"
              >
                <path d="M3 1h6l4 4v10H3zM9 1v5h4M5 9h6M5 12h4" />
              </svg>
              <span>{memory.title}</span>
              <time dateTime={memory.date}>
                {new Date(memory.date + 'T12:00:00').toLocaleDateString(undefined, {
                  month: 'short',
                  day: 'numeric',
                })}
              </time>
            </button>
          </div>
        ))}
      </div>
    </section>
  );
  const searchBar = (
    <div
      onFocus={() => setSearchActive(true)}
      onBlur={(event) => {
        const next = event.relatedTarget;
        if (!(next instanceof Node) || !event.currentTarget.contains(next)) {
          setSearchActive(false);
        }
      }}
    >
      <SearchExperience
        query={searchText}
        onQueryChange={setSearchText}
        results={results}
        isSearching={search.isFetching}
        isError={search.isError}
        onRetry={() => void search.refetch()}
        hasQuery={searchEnabled}
        inputRef={searchInputRef}
        onSelectMemory={openMemory}
        suggestions={timeline.slice(0, 4).map((memory) => memory.title)}
      />
    </div>
  );
  const workspace = (
    <section ref={reader} tabIndex={-1} className={ui.reader} aria-label="Memory workspace">
      <div className={styles.panelHeader}>
        {trail.length > 0 ? (
          <Button
            variant="quiet"
            onClick={() => {
              const last = trail[trail.length - 1];
              restoreTop.current = last.top;
              setTrail(trail.slice(0, -1));
              setSelectedId(last.id);
            }}
          >
            ← Previous memory
          </Button>
        ) : (
          <Button variant="quiet" onClick={() => switchView(inspecting ? 'list' : 'map')}>
            {inspecting ? 'Open in Library' : '← Back to 3D view'}
          </Button>
        )}
        {selectedId && (
          <Button
            variant="quiet"
            onClick={() => {
              setSelectedId(null);
              setReading(false);
              setTrail([]);
              requestAnimationFrame(() => (listSearch.current ?? searchInputRef.current)?.focus());
            }}
          >
            Close
          </Button>
        )}
      </div>
      {selectedMemory === null && selectedId === null && (
        <p className={styles.empty}>Choose a memory from the library.</p>
      )}

      {selectedId !== null && detail.isLoading && (
        <p className={styles.muted} role="status">
          Loading verified memory…
        </p>
      )}
      {selectedId !== null && detail.isError && (
        <p className={styles.error} role="alert">
          {describePersonalError(detail.error)}
        </p>
      )}

      {detail.data && (
        <>
          <div className={styles.stack}>
            <div className={ui.kicker}>
              {detail.data.knowledgeType} ·{' '}
              {new Date(detail.data.createdAt).toLocaleDateString(undefined, {
                dateStyle: 'medium',
              })}
            </div>
            <h2 className={ui.title}>{detail.data.title}</h2>
            <p className={styles.lede}>{detail.data.summary}</p>
            <div className={styles.tags}>
              {detail.data.tags.map((tag) => (
                <span key={tag} className={styles.tag}>
                  {tag}
                </span>
              ))}
            </div>
            <div className={styles.actions}>
              <Button
                variant="ghost"
                onClick={() => setForm({ mode: 'edit', detail: detail.data })}
              >
                Edit
              </Button>
              <Button variant="ghost" disabled={archive.isPending} onClick={archiveSelected}>
                {archive.isPending ? 'Preparing archive…' : 'Archive'}
              </Button>
              <Button
                variant="quiet"
                aria-expanded={fullDetails}
                onClick={() => setFullDetails((value) => !value)}
              >
                {fullDetails ? 'Hide full details' : 'Full details'}
              </Button>
            </div>
            {archive.isError && (
              <p className={styles.error} role="alert">
                {describePersonalError(archive.error)}
              </p>
            )}
            {fullDetails && (
              <>
                <div className={styles.tags}>
                  <span className={styles.tag}>{detail.data.knowledgeType}</span>
                  <span className={styles.tag}>{detail.data.importance}</span>
                  <span className={styles.tag}>{detail.data.scope}</span>
                </div>
                <dl className={styles.metaGrid}>
                  <div>
                    <dt>Provenance</dt>
                    <dd>{detail.data.origin}</dd>
                  </div>
                  <div>
                    <dt>Project</dt>
                    <dd>{detail.data.projectId ?? 'workspace'}</dd>
                  </div>
                  <div>
                    <dt>Revision</dt>
                    <dd>{detail.data.revision}</dd>
                  </div>
                  <div>
                    <dt>Created</dt>
                    <dd>{new Date(detail.data.createdAt).toLocaleString()}</dd>
                  </div>
                  <div>
                    <dt>Updated</dt>
                    <dd>{new Date(detail.data.updatedAt).toLocaleString()}</dd>
                  </div>
                  <div>
                    <dt>Relationships</dt>
                    <dd>{detail.data.relationships.length}</dd>
                  </div>
                </dl>

                <dl className={styles.metaGrid}>
                  <div>
                    <dt>Memory id</dt>
                    <dd className={styles.inlineCode}>{detail.data.id}</dd>
                  </div>
                  <div>
                    <dt>Integrity</dt>
                    <dd className={styles.inlineCode}>{detail.data.integrity}</dd>
                  </div>
                  <div>
                    <dt>Feature ids</dt>
                    <dd>{detail.data.featureIds.join(', ') || 'none'}</dd>
                  </div>
                  <div>
                    <dt>Relationships</dt>
                    <dd>
                      {detail.data.relationships.length === 0
                        ? 'none'
                        : detail.data.relationships
                            .map((relationship) => relationship.targetMemoryId)
                            .join(', ')}
                    </dd>
                  </div>
                </dl>
              </>
            )}
            {detail.data.content.trim() !== detail.data.summary.trim() && (
              <div className={styles.markdown} aria-label="Memory content">
                <MarkdownView markdown={detail.data.content} />
              </div>
            )}
          </div>

          {graph && selectedId && (
            <MemoryLinks
              key={`links-${selectedId}`}
              graph={graph}
              current={selectedId}
              title={detail.data.title}
              onOpen={(id) => {
                setTrail([...trail, { id: selectedId, top: reader.current?.scrollTop ?? 0 }]);
                setSelectedId(id);
              }}
            />
          )}
          <details key={`revisions-${selectedId}`} className={ui.revisions}>
            <summary>Revision history</summary>
            <ul className={styles.history}>
              {Array.from({ length: detail.data.revision }, (_, index) => index + 1)
                .reverse()
                .map((revision) => (
                  <li key={revision}>
                    <button
                      type="button"
                      data-active={historyRevision === revision}
                      onClick={() =>
                        setHistoryRevision(historyRevision === revision ? null : revision)
                      }
                    >
                      Revision {revision}
                      {revision === detail.data.revision ? ' (current)' : ''}
                    </button>
                  </li>
                ))}
            </ul>
            {historyRevision !== null && (
              <div className={styles.stack}>
                {history.isLoading && <p className={styles.muted}>Loading revision…</p>}
                {history.isError && (
                  <p className={styles.error} role="alert">
                    {describePersonalError(history.error)}
                  </p>
                )}
                {history.data && (
                  <>
                    <div className={styles.markdown}>
                      <MarkdownView markdown={history.data.content} />
                    </div>
                    {history.data.revision !== detail.data.revision && (
                      <Button
                        variant="ghost"
                        disabled={restore.isPending}
                        onClick={() =>
                          restore.mutate(
                            {
                              expectedIntegrity: detail.data.integrity,
                              revision: history.data.revision,
                            },
                            { onSuccess: (proposal) => setApproval(proposal) },
                          )
                        }
                      >
                        {restore.isPending ? 'Preparing restore…' : 'Restore this revision'}
                      </Button>
                    )}
                    {restore.isError && (
                      <p className={styles.error} role="alert">
                        {describePersonalError(restore.error)}
                      </p>
                    )}
                  </>
                )}
              </div>
            )}
          </details>
        </>
      )}
    </section>
  );

  return (
    <>
      {!compact && searchSlot && createPortal(searchBar, searchSlot)}
      {headerSlot &&
        createPortal(
          <div className={styles.memoriesHeaderActions}>
            {!compact && (
              <div className={ui.toggle} role="group" aria-label="Memory view">
                <button aria-pressed={view === 'map'} onClick={() => switchView('map')}>
                  <svg width="16" height="16" viewBox="0 0 20 20" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinejoin="round" aria-hidden="true">
                    <path d="M10 1.5 18 6v8l-8 4.5L2 14V6zM2 6l8 4.5L18 6M10 10.5v8"/>
                  </svg>
                  3D view
                </button>
                <button aria-pressed={view === 'list'} onClick={() => switchView('list')}>
                  <svg width="16" height="16" viewBox="0 0 20 20" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" aria-hidden="true">
                    <path d="M2 4h1m4 0h11M2 10h1m4 0h11M2 16h1m4 0h11"/>
                  </svg>
                  Library
                </button>
              </div>
            )}
            <Button
              className={ui.create}
              aria-label="New memory"
              title="New memory"
              onClick={() => setForm({ mode: 'create' })}
            >
              <svg width="16" height="16" viewBox="0 0 16 16" stroke="currentColor" strokeWidth="1.7" aria-hidden="true"><path d="M8 2v12M2 8h12"/></svg>
              <span>New memory</span>
            </Button>
            <MemoriesMenu
              prefs={{ ...prefs, view }}
              activeFilterCount={activeFilterCount}
              projectId={projectId}
              scope={scope}
              relationshipOrigin={relationshipOrigin}
              onPrefsChange={(patch) =>
                patch.view ? switchView(patch.view) : updatePrefs(patch)
              }
              onProjectChange={setProjectId}
              onScopeChange={setScope}
              onRelationshipOriginChange={setRelationshipOrigin}
            />
          </div>,
          headerSlot,
        )}
      {visitedMap && (
        <div hidden={view !== 'map'} className={ui.map}>
          {view === 'map' && !compact && prefs.recentVisible && !inspecting && browser}
          <div className={ui.stage}>
            <MemoryExplorerTemplate
              header={null}
              filters={searchActive ? null : filterChips}
              brain={
                <BrainVisualization
                  paused={view !== 'map'}
                  graph={graph}
                  isLoading={graphQuery.isLoading}
                  selectedId={selectedId}
                  highlightedIds={highlightedIds}
                  connectionsVisible={connectionsVisible}
                  onSelect={openMemory}
                  compact={compact}
                  enablePan
                />
              }
              search={compact ? searchBar : null}
              legend={
                compact && prefs.legendVisible ? (
                  <GraphLegend
                    entries={legendEntries}
                    totalMemories={graph?.nodes.length ?? 0}
                    totalConnections={graph?.edges.length ?? 0}
                  />
                ) : null
              }
              controls={<BrainControls hasSelection={selectedId !== null} />}
              timeline={
                compact && prefs.recentVisible && timeline.length > 0 ? (
                  <ActivityTimeline
                    entries={timeline}
                    selectedId={selectedId}
                    onSelect={openMemory}
                    orientation={compact ? 'horizontal' : 'vertical'}
                  />
                ) : null
              }
              details={null}
              hint={
                disconnected ? (
                  <p>
                    {describePersonalError(list.error ?? graphQuery.error)}{' '}
                    <Button variant="quiet" onClick={() => void list.refetch()}>
                      Retry
                    </Button>
                  </p>
                ) : selectedId !== null || detail.isLoading || detail.isError ? null : empty ? (
                  <p>No memories yet.</p>
                ) : graphQuery.isFetching ? (
                  <p>Refreshing the map…</p>
                ) : null
              }
            />
            {!compact && graph && graph.nodes.length > 0 && (
              <div className={ui.foot}>
                {prefs.legendVisible && (
                  <div className={ui.legend}>
                    <span>Selected</span>
                    <span>Related</span>
                    <span>Other</span>
                  </div>
                )}
                <span>Drag to rotate · Scroll to zoom</span>
              </div>
            )}
          </div>
          {inspecting && workspace}
        </div>
      )}
      {view === 'list' && (
        <div className={ui.library}>
          {filterChips}
          {disconnected && (
            <p className={styles.error} role="alert">
              {describePersonalError(list.error ?? graphQuery.error)}
            </p>
          )}
          <div className={ui.split} data-reading={!!selectedId}>
            {browser}
            {workspace}
          </div>
        </div>
      )}

      {form && (
        <MemoryForm
          mode={form.mode}
          {...(form.mode === 'edit' ? { initial: form.detail } : {})}
          onClose={() => setForm(null)}
          onProposal={(proposal) => {
            setForm(null);
            setApproval(proposal);
          }}
        />
      )}

      {approval && (
        <ApprovalDialog
          proposal={approval}
          onClose={() => setApproval(null)}
          onPublished={onPublished}
        />
      )}
    </>
  );
}
