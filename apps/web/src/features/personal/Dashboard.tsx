import { useMemo } from 'react';
import { Button } from '@/components/atoms/Button/Button';
import { describePersonalError } from './api';
import { RepositoryPanel } from './RepositoryPanel';
import {
  useAgentProposalsQuery,
  useGraphQuery,
  useIndexQuery,
  useMemoriesQuery,
  useRepositoryQuery,
} from './queries';
import styles from './personal.module.css';

/** Live dashboard over the verified personal endpoints. No placeholder data. */
export function Dashboard({
  onNavigate,
}: {
  onNavigate: (section: 'memories' | 'proposals' | 'search' | 'archive', detail?: string) => void;
}) {
  const repository = useRepositoryQuery();
  const ready = repository.data?.status === 'ready';
  const memories = useMemoriesQuery({ limit: 50 }, ready);
  const graph = useGraphQuery({}, ready);
  const index = useIndexQuery(ready);
  const proposals = useAgentProposalsQuery(ready);

  const stats = useMemo(() => {
    const items = memories.data?.items ?? [];
    const projects = new Set<string>();
    for (const item of items) {
      if (item.projectId) projects.add(item.projectId);
    }
    return {
      active: items.length,
      projects: projects.size,
      connections: graph.data?.relationships.length ?? 0,
      indexed: index.data?.indexed ?? 0,
      documents: index.data?.documents ?? 0,
      pendingProposals: proposals.data?.pendingCount ?? 0,
    };
  }, [memories.data, graph.data, index.data, proposals.data]);

  const recent = memories.data?.items.slice(0, 6) ?? [];

  return (
    <div className={styles.view}>
      <RepositoryPanel />

      {ready && (
        <section className={styles.panel} aria-labelledby="dashboard-stats">
          <div className={styles.panelHeader}>
            <h2 id="dashboard-stats" className={styles.panelTitle}>
              At a glance
            </h2>
            <Button
              variant="quiet"
              onClick={() => {
                void memories.refetch();
                void graph.refetch();
                void index.refetch();
                void proposals.refetch();
              }}
            >
              Refresh
            </Button>
          </div>
          {memories.isError ? (
            <p className={styles.error} role="alert">
              {describePersonalError(memories.error)}
            </p>
          ) : (
            <div className={styles.grid}>
              <div className={styles.stat}>
                <span className={styles.statValue}>{stats.active}</span>
                <span className={styles.statLabel}>Active memories</span>
              </div>
              <div className={styles.stat}>
                <span className={styles.statValue}>{stats.projects}</span>
                <span className={styles.statLabel}>Projects</span>
              </div>
              <div className={styles.stat}>
                <span className={styles.statValue}>{stats.connections}</span>
                <span className={styles.statLabel}>Relationships</span>
              </div>
              <div className={styles.stat}>
                <span className={styles.statValue}>{stats.indexed}</span>
                <span className={styles.statLabel}>Indexed for search</span>
              </div>
              <div className={styles.stat}>
                <span className={styles.statValue}>{stats.pendingProposals}</span>
                <span className={styles.statLabel}>Pending proposals</span>
              </div>
            </div>
          )}
          {index.data && !index.data.integrity && (
            <p className={styles.notice}>
              {index.data.recovering || index.data.readiness === 'recovering'
                ? 'Derived search index recovery is in progress. Readiness refreshes automatically.'
                : 'The keyword index reports inconsistency. Open Search to inspect or rebuild it.'}
            </p>
          )}
        </section>
      )}

      {ready && (
        <section className={styles.panel} aria-labelledby="dashboard-recent">
          <div className={styles.panelHeader}>
            <h2 id="dashboard-recent" className={styles.panelTitle}>
              Recent memories
            </h2>
            <Button variant="quiet" onClick={() => onNavigate('memories')}>
              Browse all
            </Button>
          </div>
          {recent.length === 0 ? (
            <p className={styles.empty}>
              No memories yet. Open Memories to prepare your first one.
            </p>
          ) : (
            <ul className={styles.list}>
              {recent.map((memory) => (
                <li key={memory.id}>
                  <button
                    type="button"
                    className={styles.listItem}
                    onClick={() => onNavigate('memories', memory.id)}
                  >
                    <span className={styles.itemTitle}>
                      <span>{memory.title}</span>
                      <span className={styles.tag}>{memory.knowledgeType}</span>
                    </span>
                    <span className={styles.itemMeta}>
                      <span>{new Date(memory.createdAt).toLocaleString()}</span>
                      {memory.projectId && <span>project {memory.projectId}</span>}
                      <span>rev {memory.revision}</span>
                    </span>
                    <span className={styles.snippet}>{memory.summary}</span>
                  </button>
                </li>
              ))}
            </ul>
          )}
        </section>
      )}

      <section className={styles.panel} aria-labelledby="dashboard-actions">
        <h2 id="dashboard-actions" className={styles.panelTitle}>
          Quick actions
        </h2>
        <div className={styles.actions}>
          <Button variant="solid" onClick={() => onNavigate('memories')}>
            Browse memories
          </Button>
          <Button onClick={() => onNavigate('proposals')}>
            Review proposals{stats.pendingProposals > 0 ? ` (${stats.pendingProposals})` : ''}
          </Button>
          <Button onClick={() => onNavigate('search')}>Search</Button>
          <Button onClick={() => onNavigate('archive')}>Archive and restore</Button>
        </div>
      </section>
    </div>
  );
}
