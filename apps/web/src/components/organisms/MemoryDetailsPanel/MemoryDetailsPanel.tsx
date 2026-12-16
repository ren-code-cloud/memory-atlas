import { useEffect, useRef, useState } from 'react';
import { TypeBadge } from '@/components/atoms/Badge/TypeBadge';
import { Button } from '@/components/atoms/Button/Button';
import { IconButton } from '@/components/atoms/IconButton/IconButton';
import { CloseIcon } from '@/components/icons/icons';
import { KnowledgeEvolutionPanel, KnowledgeGraphPanel } from '@/features/archive';
import type { KnowledgeEvolutionResultView, KnowledgeGraphSnapshotView } from '@/features/archive';
import type { Memory } from '@/features/memory/model/types';
import type { MemoryWithProvenance } from '@/features/memory/api/adapter';
import { formatMemoryDate } from '@/lib/formatDate';
import infrastructureStandards from '../../../../../../docs/infra/infra-standard.md?raw';
import styles from './MemoryDetailsPanel.module.css';

const onboardingSection = infrastructureStandards.match(/## 12\.[^\r\n]*\r?\n([\s\S]*)$/)?.[1] ?? '';
const onboardingChecklist = onboardingSection.split(/\r?\n/).flatMap((line) => {
  const item = line.match(/^- \[ \] (.+)$/);
  return item ? [item[1]] : [];
});

export interface MemoryEvolutionState {
  status: 'idle' | 'loading' | 'error' | 'ready';
  data?: KnowledgeEvolutionResultView;
  markdown?: string;
  onReanalyze?: () => void;
  isReanalyzing?: boolean;
}

export interface MemoryGraphSnapshotState {
  status: 'idle' | 'loading' | 'error' | 'ready';
  data?: KnowledgeGraphSnapshotView;
  onRetry?: () => void;
  isRetrying?: boolean;
}

interface MemoryDetailsPanelProps {
  memory: MemoryWithProvenance | null;
  related: Memory[];
  onSelectRelated: (id: string) => void;
  onClose: () => void;
  onFocusMemory?: (id: string) => void;
  evolution?: MemoryEvolutionState;
  graphSnapshot?: MemoryGraphSnapshotState;
}

type DetailTab = 'details' | 'connections' | 'related' | 'history';

const TABS: Array<{ id: DetailTab; label: string }> = [
  { id: 'details', label: 'Details' },
  { id: 'connections', label: 'Connections' },
  { id: 'related', label: 'Related' },
  { id: 'history', label: 'History' },
];

export function MemoryDetailsPanel({
  memory,
  related,
  onSelectRelated,
  onClose,
  onFocusMemory,
  evolution,
  graphSnapshot,
}: MemoryDetailsPanelProps) {
  const [fullDetails, setFullDetails] = useState(false);
  const [activeTab, setActiveTab] = useState<DetailTab>('details');
  const [copied, setCopied] = useState(false);
  const dialogRef = useRef<HTMLElement>(null);

  useEffect(() => {
    setFullDetails(false);
    setActiveTab('details');
    setCopied(false);
  }, [memory?.id]);

  useEffect(() => {
    if (!memory || !fullDetails) return undefined;
    dialogRef.current?.focus();
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') setFullDetails(false);
      if (event.key !== 'Tab' || !dialogRef.current) return;
      const focusable = dialogRef.current.querySelectorAll<HTMLElement>(
        'button:not(:disabled), a[href], [tabindex]:not([tabindex="-1"])',
      );
      if (!focusable.length) return;
      const first = focusable[0];
      const last = focusable[focusable.length - 1];
      if (event.shiftKey && document.activeElement === first) {
        event.preventDefault();
        last.focus();
      } else if (!event.shiftKey && document.activeElement === last) {
        event.preventDefault();
        first.focus();
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [memory, fullDetails]);

  if (!memory) return null;

  const sources = memory.sources ?? [];
  const historyCount = evolution?.status === 'ready' ? evolution.data?.events.length : undefined;
  const connectionCount = graphSnapshot?.status === 'ready' ? graphSnapshot.data?.traversal.edges.length : undefined;
  const copyMemory = async () => {
    try {
      await navigator.clipboard.writeText(`${memory.title}\n\n${memory.summary}\n\n${memory.content ?? ''}`.trim());
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1800);
    } catch {
      setCopied(false);
    }
  };

  return (
    <>
      {!fullDetails && <aside className={styles.panel} aria-label="Memory summary">
        <div className={styles.compactCard}>
          <header className={styles.compactHeader}>
            <TypeBadge type={memory.type} active />
            <IconButton label="Close memory summary" onClick={onClose} className={styles.close}>
              <CloseIcon size={15} />
            </IconButton>
          </header>
          <h2 className={styles.compactTitle}>{memory.title}</h2>
          <p className={styles.compactMeta}>
            <time dateTime={memory.date}>{formatMemoryDate(memory.date)}</time>
            <span aria-hidden="true">·</span><span>{memory.source}</span>
          </p>
          <p className={styles.compactSummary}>{memory.summary}</p>
          {memory.tags.length > 0 && (
            <ul className={styles.compactTags} aria-label="Memory tags">
              {memory.tags.slice(0, 5).map((tag) => <li key={tag}>{tag}</li>)}
              {memory.tags.length > 5 && <li>+{memory.tags.length - 5}</li>}
            </ul>
          )}
          {sources.length > 0 && (
            <section className={styles.compactSection}>
              <h3>Provenance <span>{sources.length}</span></h3>
              {sources.slice(0, 2).map((source, index) => (
                <p key={source.id ?? `${source.recordId ?? source.kind}-${index}`}>
                  <strong>{source.kind === 'raw_record' ? `Captured ${source.role ?? ''} record`.trim() : source.kind === 'human_entry' ? 'Human entry' : 'External source'}</strong>
                  {source.sessionId && <small>session {source.sessionId.slice(0, 13)}…</small>}
                </p>
              ))}
            </section>
          )}
          {related.length > 0 && (
            <section className={styles.compactSection}>
              <h3>Related <span>{related.length}</span></h3>
              <RelatedList related={related.slice(0, 3)} onSelect={onSelectRelated} />
            </section>
          )}
          <footer className={styles.compactFooter}>
            <Button variant="solid" className={styles.fullDetailsButton} onClick={() => {
              setActiveTab('details');
              setFullDetails(true);
            }}>
              Full Details <span aria-hidden="true">↗</span>
            </Button>
          </footer>
        </div>
      </aside>}

      {fullDetails && (
        <div className={styles.fullBackdrop} onMouseDown={(event) => {
          if (event.target === event.currentTarget) setFullDetails(false);
        }}>
          <section ref={dialogRef} className={styles.dialog} role="dialog" aria-modal="true" aria-labelledby="memory-detail-title" tabIndex={-1}>
            <header className={styles.topbar}>
              <nav className={styles.tabs} role="tablist" aria-label="Full memory details">
                {TABS.map((tab) => (
                  <button
                    key={tab.id}
                    type="button"
                    role="tab"
                    id={`memory-tab-${tab.id}`}
                    aria-selected={activeTab === tab.id}
                    className={`${styles.tab} ${activeTab === tab.id ? styles.activeTab : ''}`}
                    onClick={() => setActiveTab(tab.id)}
                  >
                    {tab.label}
                    {tab.id === 'connections' && connectionCount !== undefined && <span>{connectionCount}</span>}
                    {tab.id === 'related' && <span>{related.length}</span>}
                    {tab.id === 'history' && historyCount !== undefined && <span>{historyCount}</span>}
                  </button>
                ))}
              </nav>
              <IconButton label="Close full details" onClick={() => setFullDetails(false)} className={styles.close}>
                <CloseIcon size={16} />
              </IconButton>
            </header>

            <div className={styles.scrollArea}>
              <div className={styles.titleRow}>
                <div className={styles.headingGroup}>
                  <TypeBadge type={memory.type} active />
                  <h2 className={styles.title} id="memory-detail-title">{memory.title}</h2>
                  <p className={styles.meta}>
                    <time dateTime={memory.date}>{formatMemoryDate(memory.date)}</time>
                    <span>·</span><span>{memory.projectId ? 'Project memory' : 'Global memory'}</span>
                    <span>·</span><span>{memory.status ?? 'unknown'}</span>
                    <span>·</span><span>Origin: {memory.origin ?? 'unknown'}</span>
                    {memory.confidence !== undefined && <><span>·</span><span>Confidence {memory.confidence.toFixed(2)}</span></>}
                    <span>·</span><span>Provenance {sources.length}</span>
                  </p>
                </div>
                <div className={styles.actions}>
                  <Button variant="ghost" onClick={() => void copyMemory()}>{copied ? 'Copied' : 'Copy'}</Button>
                  <Button variant="ghost" onClick={() => onFocusMemory?.(memory.id)}>Open in context ↗</Button>
                </div>
              </div>

              {activeTab === 'details' && (
                <div className={styles.detailGrid} role="tabpanel" id="memory-panel-details" aria-labelledby="memory-tab-details">
                  <div className={styles.primaryColumn}>
                    <section className={styles.section}><h3>Summary</h3><p className={styles.summary}>{memory.summary}</p></section>
                    <section className={styles.section}><h3>Full details</h3>{memory.content ? <div className={styles.fullContent}>{memory.content}</div> : <p className={styles.muted}>No extended content was saved.</p>}</section>
                    {sources.some((source) => source.excerpt) && (
                      <section className={styles.section}>
                        <h3>Evidence excerpts</h3>
                        <ul className={styles.sourceList}>{sources.filter((source) => source.excerpt).map((source, index) => <li key={source.id ?? `excerpt-${index}`}><p>“{source.excerpt}”</p></li>)}</ul>
                      </section>
                    )}
                  </div>
                  <aside className={styles.sideColumn}>
                    <section className={styles.section}>
                      <h3>Links</h3>
                      {sources.some((source) => Boolean(source.externalRef)) ? (
                        <ul className={styles.linkList}>{sources.filter((source) => source.externalRef).map((source, index) => <li key={source.id ?? `${source.externalRef}-${index}`}><a href={source.externalRef} target="_blank" rel="noreferrer">{source.note ?? source.externalRef}<span aria-hidden="true">↗</span></a></li>)}</ul>
                      ) : <p className={styles.muted}>No external links were saved for this memory.</p>}
                    </section>
                    <section className={styles.section}><h3>Related memories</h3><RelatedList related={related} onSelect={onSelectRelated} /></section>
                    {memory.tags.length > 0 && <section className={styles.section}><h3>Tags</h3><ul className={styles.tags}>{memory.tags.map((tag) => <li key={tag}>{tag}</li>)}</ul></section>}
                    <section className={styles.section}>
                      <h3>Provenance</h3>
                      <p className={styles.provenanceMeta}>{memory.projectId ? 'Project memory' : 'Global memory'} · {formatMemoryDate(memory.date)} · {memory.status ?? 'unknown'}</p>
                      {sources.length > 0 ? <ul className={styles.sourceList}>{sources.map((source, index) => (
                        <li key={source.id ?? `${source.recordId ?? source.externalRef ?? source.kind}-${index}`}>
                          <strong>{source.kind === 'raw_record' ? `Captured ${source.role ?? ''} record`.trim() : source.kind === 'human_entry' ? 'Human entry' : 'External source'}</strong>
                          {source.note && <p>{source.note}</p>}
                          {(source.sessionId || source.recordId) && <code>{source.sessionId ? `session ${source.sessionId}` : ''}{source.sessionId && source.recordId ? ' · ' : ''}{source.recordId ? `record ${source.recordId}` : ''}</code>}
                        </li>
                      ))}</ul> : <p className={styles.muted}>No provenance was saved.</p>}
                    </section>
                  </aside>
                </div>
              )}

              {activeTab === 'connections' && <section className={styles.tabContent} role="tabpanel" id="memory-panel-connections" aria-label="Knowledge graph section" aria-labelledby="memory-tab-connections">
                <DeveloperHandoff memory={memory} sources={sources} graphSnapshot={graphSnapshot} />
                <h3>Knowledge graph</h3>
                <p className={styles.muted}>Stored relationships and evidence around this memory.</p>
                <AsyncState
                  status={graphSnapshot?.status ?? 'idle'}
                  label="Graph analysis"
                  loadingLabel="knowledge graph"
                  retryLabel="Retry graph"
                  refreshLabel="Refresh graph"
                  refreshingLabel="Refreshing graph…"
                  onRetry={graphSnapshot?.onRetry}
                  isRetrying={graphSnapshot?.isRetrying}
                />
                {graphSnapshot?.status === 'ready' && graphSnapshot.data && <KnowledgeGraphPanel snapshot={graphSnapshot.data} />}
              </section>}
              {activeTab === 'related' && <section className={styles.tabContent} role="tabpanel" id="memory-panel-related" aria-labelledby="memory-tab-related"><h3>Related memories</h3><p className={styles.muted}>Select a memory to open its summary. Use Full Details to inspect its evidence.</p><RelatedList related={related} onSelect={onSelectRelated} expanded /></section>}
              {activeTab === 'history' && <section className={styles.tabContent} role="tabpanel" id="memory-panel-history" aria-label="Knowledge evolution section" aria-labelledby="memory-tab-history"><h3>Knowledge history</h3><p className={styles.muted}>Evidence showing how this knowledge changed or was used over time.</p><AsyncState status={evolution?.status ?? 'idle'} label="Evolution analysis" loadingLabel="knowledge history" retryLabel="Retry analysis" refreshLabel="Re-run analysis" refreshingLabel="Re-running analysis…" onRetry={evolution?.onReanalyze} isRetrying={evolution?.isReanalyzing} />{evolution?.status === 'ready' && evolution.data && <KnowledgeEvolutionPanel evolution={evolution.data} {...(evolution.markdown ? { markdown: evolution.markdown } : {})} />}</section>}
            </div>
          </section>
        </div>
      )}
    </>
  );
}

function RelatedList({ related, onSelect, expanded = false }: { related: Memory[]; onSelect: (id: string) => void; expanded?: boolean }) {
  if (related.length === 0) return <p className={styles.muted}>No connected memories were found.</p>;
  return <ul className={`${styles.relatedList} ${expanded ? styles.relatedExpanded : ''}`}>{related.map((entry) => (
    <li key={entry.id}><button type="button" onClick={() => onSelect(entry.id)}><span className={styles.relatedDot} aria-hidden="true" /><span className={styles.relatedText}><strong>{entry.title}</strong><small>{entry.type} · {formatMemoryDate(entry.date)}</small></span><span aria-hidden="true">›</span></button></li>
  ))}</ul>;
}

function DeveloperHandoff({ memory, sources, graphSnapshot }: {
  memory: MemoryWithProvenance;
  sources: NonNullable<MemoryWithProvenance['sources']>;
  graphSnapshot?: MemoryGraphSnapshotState;
}) {
  const searchable = `${memory.title} ${memory.summary} ${memory.content ?? ''} ${memory.tags.join(' ')}`.toLowerCase();
  const isInfrastructure = /helm|kubernetes|infrastructure|networkpolicy/.test(searchable);
  const hasImplementationLinks = sources.some((source) => Boolean(source.externalRef));
  const hasNoRelationships = graphSnapshot?.status === 'ready' && (graphSnapshot.data?.traversal.edges.length ?? 0) === 0;
  const workerProbeMismatch = /worker/.test(searchable) && /exec probe|no http listener/.test(searchable);

  if (!isInfrastructure && !hasNoRelationships && hasImplementationLinks) return null;

  return (
    <section className={styles.handoff} aria-label="Developer handoff">
      <div className={styles.handoffHeading}>
        <div><span className={styles.eyebrow}>Authoritative project instructions</span><h3>Onboard this service</h3></div>
        <span className={styles.handoffStatus}>Infrastructure Standards · §12</span>
      </div>
      <p className={styles.handoffIntro}>Exact checklist text loaded from <code>docs/infra/infra-standard.md</code>. Refer to §§4–9 for the full requirements behind these items.</p>
      <ul className={styles.authoritativeChecklist}>
        {onboardingChecklist.map((item) => <li key={item}>{item}</li>)}
      </ul>
      {workerProbeMismatch && (
        <div className={styles.handoffNote}>
          <strong>Check a possible standards mismatch.</strong> This memory describes a worker without an HTTP listener and an exec probe. Infrastructure Standards §5 and §12 currently say readiness and liveness probes use <code>/health</code>. Confirm and document the worker exception in the standard before treating the memory as authoritative.
        </div>
      )}
      {hasNoRelationships && (
        <p className={styles.handoffNote}>No stored relationships connect this memory to other decisions or evidence. The graph below shows zero edges.</p>
      )}
    </section>
  );
}

function AsyncState({
  status,
  label,
  loadingLabel = label.toLowerCase(),
  retryLabel = 'Try again',
  refreshLabel,
  refreshingLabel = 'Refreshing…',
  onRetry,
  isRetrying,
}: {
  status: MemoryGraphSnapshotState['status'];
  label: string;
  loadingLabel?: string;
  retryLabel?: string;
  refreshLabel?: string;
  refreshingLabel?: string;
  onRetry?: () => void;
  isRetrying?: boolean;
}) {
  if (status === 'loading') return <p className={styles.muted}>Loading {loadingLabel}…</p>;
  if (status === 'error') return <div className={styles.stateError}><p>{label} is unavailable right now. Other memory details are unaffected.</p>{onRetry && <Button variant="quiet" onClick={onRetry} disabled={isRetrying}>{isRetrying ? refreshingLabel : retryLabel}</Button>}</div>;
  if (status === 'ready' && onRetry && refreshLabel) {
    return <Button variant="quiet" onClick={onRetry} disabled={isRetrying}>{isRetrying ? refreshingLabel : refreshLabel}</Button>;
  }
  if (status === 'idle') return <p className={styles.muted}>{label} has not been loaded yet.</p>;
  return null;
}
