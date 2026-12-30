import { useState } from 'react';
import { ProjectsIcon, RotateIcon, SearchIcon } from '@/components/icons/icons';
import ui from './Projects.module.css';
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
  const [mode, setMode] = useState<'view' | 'create' | 'edit'>('view');
  const [filter, setFilter] = useState('');
  const [linking, setLinking] = useState(false);
  const [newProjectId, setNewProjectId] = useState('');
  const [newDisplayName, setNewDisplayName] = useState('');
  const [newDescription, setNewDescription] = useState('');
  const [newSharedScope, setNewSharedScope] = useState(false);
  const [workspacePath, setWorkspacePath] = useState('');
  const [feedback, setFeedback] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  const items = projects.data?.items ?? [];
  const busy = upsert.isPending || bind.isPending || unbind.isPending;

  const visible = items.filter((item) =>
    [item.displayName, item.projectId].some((value) =>
      value.toLowerCase().includes(filter.trim().toLowerCase()),
    ),
  );
  const selected = visible.find((item) => item.projectId === selectedId) ?? visible[0] ?? null;
  const reset = () => {
    setMode('view');
    setLinking(false);
    setWorkspacePath('');
    setFeedback(null);
    setError(null);
  };
  const startForm = (project?: ProjectView) => {
    reset();
    setMode(project ? 'edit' : 'create');
    setNewDisplayName(project?.displayName ?? '');
    setNewProjectId(project?.projectId ?? '');
    setNewDescription(project?.description ?? '');
    setNewSharedScope(project?.sharedScope ?? false);
  };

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
    if (mode === 'create' && items.some((item) => item.projectId === projectId)) {
      setError(
        'That project ID is already in use. Choose another ID or edit the existing project.',
      );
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
          reset();
          setFilter('');
          setSelectedId(saved.projectId);
          setNewProjectId('');
          setNewDisplayName('');
          setNewDescription('');
          setNewSharedScope(false);
          setFeedback(`Saved “${saved.displayName}”.`);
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
      setError('Enter the full path to your project folder.');
      return;
    }
    bind.mutate(
      { projectId: selected.projectId, workspacePath: cleaned },
      {
        onSuccess: () => {
          setLinking(false);
          setWorkspacePath('');
          setFeedback(`Folder linked to ${selected.displayName}.`);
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
          setFeedback(`Folder unlinked from ${selected.displayName}.`);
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
              ? `Registered ${saved.displayName}. Searches use only this project.`
              : saved.sharedScope
                ? `Searches in ${saved.displayName} now include shared memories.`
                : `Searches now use only memories from ${saved.displayName}.`,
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
    <div className={ui.page}>
      <section className={ui.rail} aria-labelledby="projects-list-heading">
        <div className={ui.bar}>
          <h2 id="projects-list-heading">Project list</h2>
          <span className={ui.count}>
            {filter ? visible.length + ' / ' : ''}
            {items.length}
          </span>
          <button
            className={ui.refresh}
            type="button"
            aria-label="Refresh projects"
            title="Refresh projects"
            disabled={projects.isFetching || busy}
            onClick={() => void projects.refetch()}
          >
            <RotateIcon size={17} />
          </button>
        </div>
        <label className={ui.search}>
          <SearchIcon size={17} />
          <input
            type="search"
            placeholder="Find a project…"
            aria-label="Find a project"
            value={filter}
            onChange={(event) => {
              if (mode === 'view') reset();
              setFilter(event.target.value);
            }}
            disabled={busy}
          />
        </label>
        <button
          className={ui.new}
          disabled={busy || !projects.data || mode === 'create'}
          onClick={() => startForm()}
        >
          + New project
        </button>
        {projects.isLoading && <p role="status">Loading projects…</p>}
        {projects.isError && (
          <p role="alert" className={styles.error}>
            {describePersonalError(projects.error)}
          </p>
        )}
        {items.length > 0 && !visible.length && <p>No matching projects.</p>}
        <ul>
          {visible.map((item) => (
            <li key={item.projectId}>
              <button
                className={ui.item}
                disabled={busy}
                aria-current={mode !== 'create' && selected?.projectId === item.projectId}
                onClick={() => {
                  reset();
                  setSelectedId(item.projectId);
                }}
              >
                <ProjectsIcon size={18} />
                <span>
                  {item.displayName}
                  <small>
                    {item.memoryCount} {item.memoryCount === 1 ? 'memory' : 'memories'}
                    {!item.registered && (
                      <>
                        {' '}
                        · <span>historical</span>
                      </>
                    )}
                  </small>
                </span>
              </button>
            </li>
          ))}
        </ul>
      </section>

      <div className={ui.detail}>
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
        {mode !== 'view' ? (
          <form className={ui.editor} onSubmit={handleCreateOrUpdate}>
            <h2>{mode === 'create' ? 'New project' : 'Edit project'}</h2>
            <label>
              Project name
              <input
                autoFocus
                className={styles.input}
                value={newDisplayName}
                onChange={(event) => setNewDisplayName(event.target.value)}
                required
              />
            </label>
            <label>
              Project ID
              <input
                aria-label="Project ID"
                className={styles.input}
                value={newProjectId}
                readOnly={mode === 'edit'}
                onChange={(event) => setNewProjectId(event.target.value)}
                placeholder="atlas-core"
                required
              />
              <small>Your AI tools use this permanent ID to find the project.</small>
            </label>
            <label>
              Description (optional)
              <textarea
                className={styles.input}
                rows={3}
                value={newDescription}
                onChange={(event) => setNewDescription(event.target.value)}
              />
            </label>
            <label className={ui.check}>
              <input
                type="checkbox"
                checked={newSharedScope}
                onChange={(event) => setNewSharedScope(event.target.checked)}
              />
              Include shared workspace memories in project searches
            </label>
            <div className={styles.actions}>
              <button className={ui.primary} disabled={busy}>
                {upsert.isPending ? 'Saving…' : 'Save project'}
              </button>
              <Button variant="quiet" type="button" disabled={busy} onClick={reset}>
                Cancel
              </Button>
            </div>
          </form>
        ) : selected ? (
          <article key={selected.projectId} aria-label="Selected project details">
            <div className={ui.bar}>
              <h2>{selected.displayName}</h2>
              {selected.registered && (
                <Button variant="quiet" disabled={busy} onClick={() => startForm(selected)}>
                  Edit project
                </Button>
              )}
            </div>
            {selected.description && <p>{selected.description}</p>}
            {!selected.registered ? (
              <section>
                <h3>Set up this project</h3>
                <p>
                  This project has existing memories. Register it to link folders and manage
                  search settings.
                </p>
                <button
                  className={ui.primary}
                  disabled={busy}
                  onClick={handleRegisterOrToggleSharedScope}
                >
                  Register historical project
                </button>
              </section>
            ) : (
              <>
                <section>
                  <div className={ui.bar}>
                    <h3>Linked folders</h3>
                    {!linking && (
                      <button
                        className={ui.primary}
                        disabled={busy}
                        onClick={() => setLinking(true)}
                      >
                        Link folder
                      </button>
                    )}
                  </div>
                  {!selected.workspacePaths.length && (
                    <p>
                      Link your local project folder so supported AI tools can find the right
                      memories.
                    </p>
                  )}
                  {selected.workspacePaths.map((path) => (
                    <div key={path} className={ui.path}>
                      <ProjectsIcon size={17} />
                      <code>{path}</code>
                      <Button
                        variant="quiet"
                        disabled={busy}
                        onClick={() => handleUnbind(path)}
                      >
                        Unlink
                      </Button>
                    </div>
                  ))}
                  {linking && (
                    <form className={ui.link} onSubmit={handleBindWorkspace}>
                      <label>
                        Full folder path
                        <input
                          autoFocus
                          required
                          className={styles.input}
                          placeholder="e.g. C:\Work\atlas or /home/dev/atlas"
                          value={workspacePath}
                          onChange={(event) => setWorkspacePath(event.target.value)}
                        />
                      </label>
                      <div className={styles.actions}>
                        <button className={ui.primary} disabled={busy}>
                          {bind.isPending ? 'Linking…' : 'Save folder'}
                        </button>
                        <Button type="button" variant="quiet" disabled={busy} onClick={reset}>
                          Cancel
                        </Button>
                      </div>
                    </form>
                  )}
                </section>
                <section>
                  <h3>Search scope</h3>
                  <p>
                    {selected.sharedScope
                      ? 'Searches include this project and shared workspace memories.'
                      : 'Searches use only memories from this project.'}
                  </p>
                  <label className={ui.check}>
                    <input
                      type="checkbox"
                      checked={selected.sharedScope}
                      disabled={busy}
                      onChange={handleRegisterOrToggleSharedScope}
                    />
                    Include shared workspace memories
                  </label>
                </section>
              </>
            )}
            <details className={ui.config}>
              <summary>AI client configuration</summary>
              <p>
                Project ID <code>{selected.projectId}</code>
              </p>
              <p>
                For clients that read a workspace file, use this configuration in{' '}
                <code>.memory-atlas/workspace.json</code>.
              </p>
              <pre>{workspaceJsonSnippet}</pre>
            </details>
          </article>
        ) : items.length ? (
          <p>Try another project name or ID.</p>
        ) : (
          projects.data && (
            <>
              <h2>Create your first project</h2>
              <p>Choose New project to organize memories for a codebase.</p>
            </>
          )
        )}
      </div>
    </div>
  );
}
