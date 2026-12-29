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
  const view = prefs.view;
  const connectionsVisible = prefs.connectionsVisible;

  // The shell owns the header slot placement; this body owns what goes in it.
  const [headerSlot, setHeaderSlot] = useState<Element | null>(null);
  useEffect(() => {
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
  const compact = useIsCompactViewport();
  useSearchFocusShortcut(searchInputRef);

  useEffect(() => {
    if (initialMemoryId) setSelectedId(initialMemoryId);
  }, [initialMemoryId]);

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
      }
    },
    [approval],
  );

  const disconnected = list.isError || graphQuery.isError;
  const empty = list.data !== undefined && timeline.length === 0;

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

  const selectedRelationships = useMemo(() => {
    if (!selectedId || !graph) return { confirmed: [], inferred: [] };
    const confirmed: Array<{
      id: string;
      targetId: string;
      targetTitle: string;
      kind: string;
      explanation?: string;
    }> = [];
    const inferred: Array<{
      id: string;
      targetId: string;
      targetTitle: string;
      kind: string;
      confidence?: number;
      explanation?: string;
      signals?: string[];
    }> = [];
    for (const edge of graph.edges) {
      const isSource = edge.source.memory.id === selectedId;
      const isTarget = edge.target.memory.id === selectedId;
      if (!isSource && !isTarget) continue;
      const other = isSource ? edge.target.memory : edge.source.memory;
      if ((edge.origin ?? 'confirmed') === 'inferred') {
        inferred.push({
          id: edge.id,
          targetId: other.id,
          targetTitle: other.title,
          kind: edge.kind ?? 'related',
          confidence: edge.confidence,
          explanation: edge.explanation,
          signals: edge.signals,
        });
      } else {
        confirmed.push({
          id: edge.id,
          targetId: other.id,
          targetTitle: other.title,
          kind: edge.kind ?? 'related_to',
          explanation: edge.explanation,
        });
      }
    }
    return { confirmed, inferred };
  }, [graph, selectedId]);

  const workspace = (
    <section
      className={view === 'map' ? styles.workspacePanel : `${styles.panel} ${styles.detail}`}
      aria-label="Memory workspace"
    >
      <div className={styles.panelHeader}>
        <h2 className={styles.panelTitle}>Memory workspace</h2>
        {selectedId && (
          <Button variant="quiet" onClick={() => setSelectedId(null)}>
            Close
          </Button>
        )}
      </div>

      {selectedMemory === null && selectedId === null && (
        <p className={styles.empty}>
          Select a memory in the map, timeline or search results.
        </p>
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
            <h3 className={styles.panelTitle}>{detail.data.title}</h3>
            <p className={styles.lede}>{detail.data.summary}</p>
            <div className={styles.tags}>
              <span className={styles.tag}>{detail.data.knowledgeType}</span>
              <span className={styles.tag}>{detail.data.importance}</span>
              <span className={styles.tag}>{detail.data.scope}</span>
              {detail.data.tags.map((tag) => (
                <span key={tag} className={styles.tag}>
                  {tag}
                </span>
              ))}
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
            <div className={styles.actions}>
              <Button
                variant="solid"
                onClick={() => setForm({ mode: 'edit', detail: detail.data })}
              >
                Edit
              </Button>
              <Button
                variant="ghost"
                disabled={archive.isPending}
                onClick={archiveSelected}
              >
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
            )}
            <div className={styles.markdown} aria-label="Memory content">
              <MarkdownView markdown={detail.data.content} />
            </div>
          </div>

          {(selectedRelationships.confirmed.length > 0 ||
            selectedRelationships.inferred.length > 0) && (
            <div className={styles.stack} aria-label="Discovered relationships">
              {selectedRelationships.confirmed.length > 0 && (
                <div className={styles.stack}>
                  <p className={styles.fieldLabel}>
                    Confirmed links ({selectedRelationships.confirmed.length})
                  </p>
                  <ul className={styles.list}>
                    {selectedRelationships.confirmed.map((link) => (
                      <li key={link.id}>
                        <button
                          type="button"
                          className={styles.listItem}
                          onClick={() => setSelectedId(link.targetId)}
                        >
                          <span className={styles.itemTitle}>
                            <span>{link.targetTitle}</span>
                            <span className={styles.tag}>confirmed · {link.kind}</span>
                          </span>
                          {link.explanation && (
                            <span className={styles.snippet}>{link.explanation}</span>
                          )}
                        </button>
                      </li>
                    ))}
                  </ul>
                </div>
              )}

              {selectedRelationships.inferred.length > 0 && (
                <div className={styles.stack}>
                  <p className={styles.fieldLabel}>
                    Inferred links ({selectedRelationships.inferred.length})
                  </p>
                  <p className={styles.muted}>
                    Derived read-only links from local embeddings and approved metadata. Canonical
                    Markdown is never modified automatically.
                  </p>
                  <ul className={styles.list}>
                    {selectedRelationships.inferred.map((link) => (
                      <li key={link.id}>
                        <button
                          type="button"
                          className={styles.listItem}
                          onClick={() => setSelectedId(link.targetId)}
                        >
                          <span className={styles.itemTitle}>
                            <span>{link.targetTitle}</span>
                            <span className={styles.tag}>
                              inferred · {link.kind}
                              {link.confidence !== undefined
                                ? ` · ${Math.round(link.confidence * 100)}%`
                                : ''}
                            </span>
                          </span>
                          {link.explanation && (
                            <span className={styles.snippet}>{link.explanation}</span>
                          )}
                        </button>
                      </li>
                    ))}
                  </ul>
                </div>
              )}
            </div>
          )}

          <div className={styles.stack}>
            <p className={styles.fieldLabel}>Revision history</p>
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
          </div>
        </>
      )}
    </section>
  );

  return (
    <>
      {headerSlot &&
        createPortal(
          <div className={styles.memoriesHeaderActions}>
            <Button
              variant="solid"
              aria-label="New memory"
              onClick={() => setForm({ mode: 'create' })}
            >
              New memory
            </Button>
            <MemoriesMenu
              prefs={prefs}
              activeFilterCount={activeFilterCount}
              projectId={projectId}
              scope={scope}
              relationshipOrigin={relationshipOrigin}
              onPrefsChange={updatePrefs}
              onProjectChange={setProjectId}
              onScopeChange={setScope}
              onRelationshipOriginChange={setRelationshipOrigin}
            />
          </div>,
          headerSlot,
        )}
      {view === 'map' ? (
        <MemoryExplorerTemplate
          header={null}
          filters={searchActive ? null : filterChips}
          brain={
            <BrainVisualization
              graph={graph}
              isLoading={graphQuery.isLoading}
              selectedId={selectedId}
              highlightedIds={highlightedIds}
              connectionsVisible={connectionsVisible}
              onSelect={setSelectedId}
              compact={compact}
              enablePan
            />
          }
          search={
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
                onSelectMemory={setSelectedId}
                suggestions={timeline.slice(0, 4).map((memory) => memory.title)}
              />
            </div>
          }
          legend={
            prefs.legendVisible ? (
              <GraphLegend
                entries={legendEntries}
                totalMemories={graph?.nodes.length ?? 0}
                totalConnections={graph?.edges.length ?? 0}
              />
            ) : null
          }
          controls={<BrainControls hasSelection={selectedId !== null} />}
          timeline={
            prefs.recentVisible && timeline.length > 0 ? (
              <ActivityTimeline
                entries={timeline}
                selectedId={selectedId}
                onSelect={setSelectedId}
                orientation={compact ? 'horizontal' : 'vertical'}
              />
            ) : null
          }
          details={
            selectedId !== null || detail.isLoading || detail.isError ? workspace : null
          }
          hint={
            disconnected ? (
              <p>
                {describePersonalError(list.error ?? graphQuery.error)}{' '}
                <Button variant="quiet" onClick={() => void list.refetch()}>
                  Retry
                </Button>
              </p>
            ) : selectedId !== null || detail.isLoading || detail.isError ? null : empty ? (
              <p>No memories yet. Use New memory to prepare the first one.</p>
            ) : graphQuery.isFetching ? (
              <p>Refreshing the map…</p>
            ) : null
          }
        />
      ) : (
        <div className={styles.listView}>
          {filterChips}
          {disconnected && (
            <p className={styles.error} role="alert">
              {describePersonalError(list.error ?? graphQuery.error)}
            </p>
          )}
          <div className={styles.split}>
            <section className={styles.panel} aria-labelledby="memory-list-title">
              <div className={styles.panelHeader}>
                <h2 id="memory-list-title" className={styles.panelTitle}>
                  All memories
                </h2>
                <span className={styles.pill}>{timeline.length}</span>
              </div>
              {empty && <p className={styles.empty}>No memories yet.</p>}
              <ul className={styles.list}>
                {timeline.map((memory) => (
                  <li key={memory.id}>
                    <button
                      type="button"
                      className={styles.listItem}
                      data-active={selectedId === memory.id}
                      onClick={() => setSelectedId(memory.id)}
                    >
                      <span className={styles.itemTitle}>
                        <span>{memory.title}</span>
                        <span className={styles.tag}>{memory.type}</span>
                      </span>
                      <span className={styles.itemMeta}>
                        <span>{memory.date}</span>
                        {memory.projectId && <span>project {memory.projectId}</span>}
                      </span>
                      <span className={styles.snippet}>{memory.summary}</span>
                    </button>
                  </li>
                ))}
              </ul>
            </section>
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
