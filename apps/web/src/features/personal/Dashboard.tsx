import { useRef } from 'react';
import { SearchIcon, RotateIcon } from '@/components/icons/icons';
import { useSearchFocusShortcut } from '@/hooks/useSearchFocusShortcut';
import ui from './Review.module.css';

import { Button } from '@/components/atoms/Button/Button';
import { describePersonalError } from './api';
import { RepositoryPanel } from './RepositoryPanel';
import {
  useAgentProposalsQuery,
  useIndexQuery,
  useMemoriesQuery,
  useRepositoryQuery,
} from './queries';
import styles from './personal.module.css';

function DocumentIcon() {
  return (
    <svg
      aria-hidden="true"
      width="18"
      height="20"
      viewBox="0 0 18 20"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.4"
    >
      <path d="M3 1h7l5 5v13H3zM10 1v5h5" />
    </svg>
  );
}

/** Live dashboard over the verified personal endpoints. No placeholder data. */
export function Dashboard({
  onNavigate,
}: {
  onNavigate: (
    section: 'memories' | 'proposals' | 'search' | 'archive',
    detail?: string,
  ) => void;
}) {
  const input = useRef<HTMLInputElement>(null);
  useSearchFocusShortcut(input);
  const repository = useRepositoryQuery();
  const ready = repository.data?.status === 'ready';
  const memories = useMemoriesQuery({ limit: 50 }, ready);
  const index = useIndexQuery(ready);
  const proposals = useAgentProposalsQuery(ready);

  const pending = proposals.data?.pendingCount ?? 0;
  const recent = memories.data?.items.slice(0, 6) ?? [];

  if (!ready) return <RepositoryPanel />;

  return (
    <div className={ui.dashboard}>
      <form
        className={ui.search}
        role="search"
        onSubmit={(event) => {
          event.preventDefault();
          onNavigate('search', input.current?.value.trim());
        }}
      >
        <button aria-label="Search memories">
          <SearchIcon size={21} />
        </button>
        <input
          ref={input}
          type="search"
          placeholder="Search memories…"
          aria-label="Search memories"
        />
        <kbd>Ctrl K</kbd>
      </form>
      {index.data && !index.data.integrity && (
        <p className={styles.notice} role="status">
          {index.data.recovering || index.data.readiness === 'recovering'
            ? 'Search index recovery in progress.'
            : 'The search index needs attention. Open Search to check it.'}
        </p>
      )}
      <div className={ui.columns}>
        <section aria-labelledby="dashboard-recent">
          <div className={styles.panelHeader}>
            <h2 id="dashboard-recent" className={ui.heading}>
              Recent memories
            </h2>
            <Button variant="quiet" onClick={() => onNavigate('memories')}>
              Browse all →
            </Button>
          </div>
          {memories.isLoading ? (
            <p role="status">Loading memories…</p>
          ) : memories.isError ? (
            <p className={styles.error} role="alert">
              {describePersonalError(memories.error)}
            </p>
          ) : recent.length === 0 ? (
            <p className={styles.empty}>No memories yet.</p>
          ) : (
            <ul className={ui.list}>
              {recent.map((memory) => (
                <li key={memory.id}>
                  <button
                    type="button"
                    className={ui.row}
                    onClick={() => onNavigate('memories', memory.id)}
                  >
                    <DocumentIcon />
                    <span>
                      <strong>{memory.title}</strong>
                      <small>
                        {memory.projectId ?? 'Workspace'} ·{' '}
                        {memory.knowledgeType.replace(/_/g, ' ')}
                      </small>
                    </span>
                    <time dateTime={memory.createdAt}>
                      {new Date(memory.createdAt).toLocaleDateString(undefined, {
                        month: 'short',
                        day: 'numeric',
                      })}
                    </time>
                  </button>
                </li>
              ))}
            </ul>
          )}
        </section>
        <section>
          <h2 className={ui.heading}>
            Pending proposals {proposals.data && <span>{pending}</span>}
          </h2>
          {proposals.isLoading ? (
            <p role="status">Loading proposals…</p>
          ) : proposals.isError ? (
            <p role="alert">{describePersonalError(proposals.error)}</p>
          ) : pending === 0 ? (
            <p className={styles.empty}>No pending proposals.</p>
          ) : (
            <ul className={ui.list}>
              {proposals.data?.items.slice(0, 4).map((item) => (
                <li key={item.token}>
                  <button
                    className={ui.row}
                    onClick={() => onNavigate('proposals', item.token)}
                  >
                    <DocumentIcon />
                    <span>
                      <strong>{item.title}</strong>
                      <small>{item.projectId ?? 'Workspace'}</small>
                    </span>
                    <span aria-hidden="true">›</span>
                  </button>
                </li>
              ))}
            </ul>
          )}
          <button className={ui.primary} onClick={() => onNavigate('proposals')}>
            Review proposals →
          </button>
        </section>
      </div>
      <div className={ui.footer}>
        <span className={styles.muted} data-testid="repository-status">
          Repository ready
        </span>
        <div className={styles.actions}>
          <Button variant="quiet" onClick={() => onNavigate('archive')}>
            Archive
          </Button>
          <Button
            variant="quiet"
            onClick={() => {
              void repository.refetch();
              void memories.refetch();
              void index.refetch();
              void proposals.refetch();
            }}
          >
            <RotateIcon size={16} /> Refresh
          </Button>
        </div>
      </div>
    </div>
  );
}
