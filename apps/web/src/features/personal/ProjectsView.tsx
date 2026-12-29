import { useMemo, useState } from 'react';
import { Button } from '@/components/atoms/Button/Button';
import { describePersonalError } from './api';
import {
  useBindProjectWorkspace,
  useProjectsQuery,
  useUnbindProjectWorkspace,
  useUpsertProject,
} from './queries';
import { RequireRepository } from './RequireRepository';
import type { ProjectView } from './types';
import styles from './personal.module.css';

export function ProjectsView() {
  return (
    <RequireRepository>
      <ProjectsBody />
    </RequireRepository>
  );
}

function ProjectsBody() {
  const projects = useProjectsQuery(true);
  const upsert = useUpsertProject();
  const bind = useBindProjectWorkspace();
  const unbind = useUnbindProjectWorkspace();

  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [newProjectId, setNewProjectId] = useState('');
  const [newDisplayName, setNewDisplayName] = useState('');
  const [newDescription, setNewDescription] = useState('');
  const [newSharedScope, setNewSharedScope] = useState(false);
  const [workspacePath, setWorkspacePath] = useState('');
  const [feedback, setFeedback] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  const items = projects.data?.items ?? [];
  const selected: ProjectView | null = useMemo(
    () => items.find((item) => item.projectId === selectedId) ?? items[0] ?? null,
    [items, selectedId],
  );

  const busy = upsert.isPending || bind.isPending || unbind.isPending;

  const handleCreateOrUpdate = (event: React.FormEvent) => {
    event.preventDefault();
    setError(null);
    setFeedback(null);
    const projectId = newProjectId.trim();
    const displayName = newDisplayName.trim();
    if (!projectId || !displayName) {
      setError('Project ID and display name are required.');
      return;
    }
    upsert.mutate(
      {
        projectId,
        displayName,
        description: newDescription.trim(),
        sharedScope: newSharedScope,
      },
      {
        onSuccess: (saved) => {
          setSelectedId(saved.projectId);
          setNewProjectId('');
          setNewDisplayName('');
          setNewDescription('');
          setNewSharedScope(false);
          setFeedback(`Saved stable project "${saved.projectId}".`);
        },
        onError: (failure) => setError(describePersonalError(failure)),
      },
    );
  };

  const handleBindWorkspace = (event: React.FormEvent) => {
    event.preventDefault();
    if (!selected) return;
    setError(null);
    setFeedback(null);
    const cleaned = workspacePath.trim();
    if (!cleaned) {
      setError('Enter an absolute workspace path to bind.');
      return;
    }
    bind.mutate(
      { projectId: selected.projectId, workspacePath: cleaned },
      {
        onSuccess: () => {
          setWorkspacePath('');
          setFeedback(`Bound workspace path to "${selected.projectId}".`);
        },
        onError: (failure) => setError(describePersonalError(failure)),
      },
    );
  };

  const handleUnbind = (pathToRemove: string) => {
    if (!selected) return;
    setError(null);
    setFeedback(null);
    unbind.mutate(
      { projectId: selected.projectId, workspacePath: pathToRemove },
      {
        onSuccess: () => {
          setFeedback(`Unbound "${pathToRemove}" from "${selected.projectId}".`);
        },
        onError: (failure) => setError(describePersonalError(failure)),
      },
    );
  };

  const handleRegisterOrToggleSharedScope = () => {
    if (!selected) return;
    setError(null);
    setFeedback(null);
    const nextSharedScope = selected.registered ? !selected.sharedScope : false;
    upsert.mutate(
      {
        projectId: selected.projectId,
        displayName: selected.displayName,
        description: selected.description,
        sharedScope: nextSharedScope,
      },
      {
        onSuccess: (saved) => {
          setFeedback(
            !selected.registered
              ? `Registered historical project "${saved.projectId}" with strict project isolation.`
              : saved.sharedScope
                ? `Enabled intentional shared scope for "${saved.projectId}".`
                : `Restricted "${saved.projectId}" to strict project-only scope.`,
          );
        },
        onError: (failure) => setError(describePersonalError(failure)),
      },
    );
  };

  const workspaceJsonSnippet = selected
    ? JSON.stringify(
        {
          version: 1,
          projectId: selected.projectId,
          sharedScope: selected.sharedScope,
        },
        null,
        2,
      )
    : null;

  return (
    <div className={styles.view}>
      {feedback && (
        <p className={styles.notice} role="status">
          {feedback}
        </p>
      )}
      {error && (
        <p className={styles.error} role="alert">
          {error}
        </p>
      )}

      <section className={styles.panel} aria-labelledby="projects-list-heading">
        <div className={styles.panelHeader}>
          <div className={styles.row}>
            <h2 id="projects-list-heading" className={styles.panelTitle}>
              Registered and historical projects
            </h2>
            <span className={styles.pill}>{items.length}</span>
          </div>
          <Button variant="quiet" disabled={projects.isFetching} onClick={() => void projects.refetch()}>
            Refresh
          </Button>
        </div>

        {projects.isError ? (
          <p className={styles.error} role="alert">
            {describePersonalError(projects.error)}
          </p>
        ) : projects.isLoading ? (
          <p className={styles.muted}>Loading projects…</p>
        ) : items.length === 0 ? (
          <p className={styles.empty}>
            No projects yet. Register a stable project below to map workspaces and isolate
            retrieval.
          </p>
        ) : (
          <div className={styles.inboxGrid}>
            <ul className={styles.list} aria-label="Project list">
              {items.map((item) => {
                const active = item.projectId === selected?.projectId;
                return (
                  <li key={item.projectId}>
                    <button
                      type="button"
                      className={`${styles.listItem} ${active ? styles.listItemActive : ''}`}
                      aria-current={active ? 'true' : undefined}
                      onClick={() => {
                        setSelectedId(item.projectId);
                        setError(null);
                      }}
                    >
                      <span className={styles.itemTitle}>
                        <span>{item.displayName}</span>
                        <span className={styles.tag}>
                          {item.registered ? 'registered' : 'historical'}
                        </span>
                      </span>
                      <span className={styles.itemMeta}>
                        <span className={styles.inlineCode}>{item.projectId}</span>
                        <span>{item.memoryCount} memories</span>
                        <span>{item.workspacePaths.length} workspaces</span>
                        {item.sharedScope && <span>shared scope</span>}
                      </span>
                    </button>
                  </li>
                );
              })}
            </ul>

            {selected && (
              <div className={styles.inboxDetail} aria-label="Selected project details">
                <div className={styles.panelHeader}>
                  <div>
                    <h3 className={styles.panelTitle}>{selected.displayName}</h3>
                    <p className={styles.muted}>
                      Stable ID <span className={styles.inlineCode}>{selected.projectId}</span> ·{' '}
                      {selected.memoryCount} active memories
                    </p>
                  </div>
                  <span
                    className={`${styles.pill} ${selected.sharedScope ? styles.pillReady : ''}`}
                  >
                    {selected.sharedScope ? 'Shared scope opted in' : 'Strict project isolation'}
                  </span>
                </div>

                {selected.description && <p className={styles.lede}>{selected.description}</p>}

                <div className={styles.actions}>
                  <Button
                    variant="ghost"
                    disabled={busy}
                    onClick={handleRegisterOrToggleSharedScope}
                  >
                    {selected.registered
                      ? selected.sharedScope
                        ? 'Switch to strict isolation'
                        : 'Enable intentional shared scope'
                      : 'Register historical project'}
                  </Button>
                </div>

                <div className={styles.stack}>
                  <p className={styles.fieldLabel}>Bound workspace paths</p>
                  {selected.workspacePaths.length === 0 ? (
                    <p className={styles.muted}>No explicit workspace paths bound yet.</p>
                  ) : (
                    <ul className={styles.list}>
                      {selected.workspacePaths.map((boundPath) => (
                        <li key={boundPath} className={styles.panelHeader}>
                          <span className={styles.inlineCode}>{boundPath}</span>
                          <Button
                            variant="quiet"
                            disabled={busy}
                            onClick={() => handleUnbind(boundPath)}
                          >
                            Unbind
                          </Button>
                        </li>
                      ))}
                    </ul>
                  )}

                  {selected.registered && (
                    <form className={styles.actions} onSubmit={handleBindWorkspace}>
                      <label className={styles.field} style={{ flex: 1 }}>
                        <span className="visually-hidden">Absolute workspace path</span>
                        <input
                          className={styles.input}
                          placeholder="C:\Users\dev\repos\my-project or /home/dev/my-project"
                          value={workspacePath}
                          onChange={(event) => setWorkspacePath(event.target.value)}
                        />
                      </label>
                      <Button type="submit" variant="solid" disabled={busy}>
                        Bind workspace
                      </Button>
                    </form>
                  )}
                </div>

                {workspaceJsonSnippet && (
                  <div className={styles.stack}>
                    <p className={styles.fieldLabel}>
                      Explicit client config (<span className={styles.inlineCode}>.memory-atlas/workspace.json</span>)
                    </p>
                    <pre className={styles.presentation}>{workspaceJsonSnippet}</pre>
                  </div>
                )}
              </div>
            )}
          </div>
        )}
      </section>

      <section className={styles.panel} aria-labelledby="create-project-heading">
        <h2 id="create-project-heading" className={styles.panelTitle}>
          Register stable project
        </h2>
        <form className={styles.stack} onSubmit={handleCreateOrUpdate}>
          <div className={styles.inboxFormRow}>
            <label className={styles.field}>
              <span className={styles.fieldLabel}>Stable project ID</span>
              <input
                className={styles.input}
                placeholder="e.g. memory-atlas-core"
                value={newProjectId}
                onChange={(event) => setNewProjectId(event.target.value)}
                required
              />
            </label>
            <label className={styles.field}>
              <span className={styles.fieldLabel}>Display name</span>
              <input
                className={styles.input}
                placeholder="e.g. Memory Atlas Core"
                value={newDisplayName}
                onChange={(event) => setNewDisplayName(event.target.value)}
                required
              />
            </label>
          </div>
          <label className={styles.field}>
            <span className={styles.fieldLabel}>Description (optional)</span>
            <input
              className={styles.input}
              value={newDescription}
              onChange={(event) => setNewDescription(event.target.value)}
            />
          </label>
          <label className={styles.actions}>
            <input
              type="checkbox"
              checked={newSharedScope}
              onChange={(event) => setNewSharedScope(event.target.checked)}
            />
            <span className={styles.muted}>
              Include intentional workspace-shared memories alongside this project during retrieval
            </span>
          </label>
          <div className={styles.actions}>
            <Button type="submit" variant="solid" disabled={busy}>
              {upsert.isPending ? 'Saving…' : 'Save project'}
            </Button>
          </div>
        </form>
      </section>
    </div>
  );
}
