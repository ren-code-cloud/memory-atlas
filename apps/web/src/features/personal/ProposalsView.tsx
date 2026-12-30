import ui from './Review.module.css';
import { RotateIcon, ProjectsIcon } from '@/components/icons/icons';
import { useEffect, useMemo, useState } from 'react';
import { Button } from '@/components/atoms/Button/Button';
import { MarkdownView } from '@/features/archive/markdown';
import { describePersonalError } from './api';
import { ApprovalDialog } from './ApprovalDialog';
import {
  useAdoptAgentProposal,
  useAgentProposalsQuery,
  useDiscardAgentProposal,
} from './queries';
import { RequireRepository } from './RequireRepository';
import {
  IMPORTANCE_LEVELS,
  KNOWLEDGE_TYPES,
  type AdoptAgentProposalRequest,
  type AgentProposalView,
  type Importance,
  type KnowledgeType,
  type ProposalView,
  type SavedResponse,
} from './types';
import styles from './personal.module.css';

interface EditDraftState {
  title: string;
  summary: string;
  content: string;
  knowledgeType: KnowledgeType;
  importance: Importance;
  projectId: string;
  tags: string;
}

function toEditState(item: AgentProposalView): EditDraftState {
  return {
    title: item.title,
    summary: item.summary,
    content: item.content,
    knowledgeType: item.knowledgeType,
    importance: item.importance,
    projectId: item.projectId ?? '',
    tags: item.tags.join(', '),
  };
}

function parseTags(raw: string): string[] {
  return raw
    .split(',')
    .map((entry) => entry.trim())
    .filter((entry) => entry.length > 0);
}

function formatSourceLabel(item: AgentProposalView): string {
  if (item.sourcePlatform && item.sourcePlatform.trim().length > 0) {
    return item.sourcePlatform;
  }
  return 'agent';
}

export function ProposalsView({
  onOpenMemory,
  initialToken,
}: {
  initialToken?: string;
  onOpenMemory?: (memoryId: string) => void;
}) {
  return (
    <RequireRepository>
      <ProposalsInboxBody initialToken={initialToken} onOpenMemory={onOpenMemory} />
    </RequireRepository>
  );
}

function ProposalsInboxBody({
  onOpenMemory,
  initialToken,
}: {
  initialToken?: string;
  onOpenMemory?: (memoryId: string) => void;
}) {
  const inbox = useAgentProposalsQuery(true);
  const adopt = useAdoptAgentProposal();
  const discard = useDiscardAgentProposal();

  const [selectedToken, setSelectedToken] = useState<string | null>(initialToken ?? null);
  const [sourceFilter, setSourceFilter] = useState<string>('all');
  const [editing, setEditing] = useState(false);
  const [editForm, setEditForm] = useState<EditDraftState | null>(null);
  const [approval, setApproval] = useState<ProposalView | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [published, setPublished] = useState<SavedResponse | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);

  const items = inbox.data?.items ?? [];
  const pendingCount = inbox.data?.pendingCount ?? items.length;

  const sources = useMemo(() => {
    const unique = new Set<string>();
    for (const item of items) {
      unique.add(formatSourceLabel(item));
    }
    return Array.from(unique).sort();
  }, [items]);

  const filtered = useMemo(() => {
    if (sourceFilter === 'all') return items;
    return items.filter((item) => formatSourceLabel(item) === sourceFilter);
  }, [items, sourceFilter]);

  useEffect(() => {
    if (!inbox.data) return;
    if (filtered.length === 0) {
      setSelectedToken(null);
      setEditing(false);
      setEditForm(null);
      return;
    }
    if (!selectedToken || !filtered.some((item) => item.token === selectedToken)) {
      setSelectedToken(filtered[0].token);
      setEditing(false);
      setEditForm(null);
    }
  }, [filtered, selectedToken, inbox.data]);

  const selected = useMemo(
    () => filtered.find((item) => item.token === selectedToken) ?? filtered[0] ?? null,
    [filtered, selectedToken],
  );

  const busy = adopt.isPending || discard.isPending;

  const beginEdit = () => {
    if (!selected) return;
    setActionError(null);
    setEditForm(toEditState(selected));
    setEditing(true);
  };

  const cancelEdit = () => {
    setEditing(false);
    setEditForm(null);
    setActionError(null);
  };

  const submitAdopt = (withEdits: boolean) => {
    if (!selected) return;
    setActionError(null);
    setNotice(null);
    setPublished(null);

    let edits: AdoptAgentProposalRequest | undefined;
    if (withEdits && editForm) {
      const title = editForm.title.trim();
      const summary = editForm.summary.trim();
      const content = editForm.content.trim();
      if (!title || !summary || !content) {
        setActionError('Title, summary, and content are required before adopting a proposal.');
        return;
      }
      edits = {
        title,
        summary,
        content,
        knowledgeType: editForm.knowledgeType,
        importance: editForm.importance,
        projectId: editForm.projectId.trim() ? editForm.projectId.trim() : null,
        tags: parseTags(editForm.tags),
      };
    }

    adopt.mutate(
      { token: selected.token, edits },
      {
        onSuccess: (proposal) => {
          setEditing(false);
          setEditForm(null);
          setApproval(proposal);
        },
        onError: (failure) => {
          setActionError(describePersonalError(failure));
          void inbox.refetch();
        },
      },
    );
  };

  const handleDiscard = () => {
    if (!selected) return;
    setActionError(null);
    setNotice(null);
    setPublished(null);
    discard.mutate(selected.token, {
      onSuccess: () => {
        setEditing(false);
        setEditForm(null);
        setNotice(
          `Proposal "${selected.title}" was rejected and discarded. Nothing was published.`,
        );
      },
      onError: (failure) => {
        setActionError(describePersonalError(failure));
        void inbox.refetch();
      },
    });
  };

  return (
    <div data-inbox className={ui.inbox}>
      {published && (
        <div className={styles.banner} role="status">
          <span>
            Published approved memory{' '}
            <span className={styles.inlineCode}>{published.memory}</span> at revision{' '}
            {published.revision}.
          </span>
          {onOpenMemory && (
            <Button variant="quiet" onClick={() => onOpenMemory(published.memory)}>
              Open memory
            </Button>
          )}
        </div>
      )}

      {notice && (
        <p className={styles.notice} role="status">
          {notice}
        </p>
      )}

      {actionError && (
        <p className={styles.error} role="alert">
          {actionError}
        </p>
      )}

      <section className={ui.queue} aria-labelledby="proposal-inbox-heading">
        <div className={ui.rail}>
          <div className={ui.queueHead}>
            <div className={styles.row}>
              <h2
                id="proposal-inbox-heading"
                className={ui.heading}
                aria-label="Proposal queue"
              >
                Pending
              </h2>
              <span className={ui.number}>
                <span aria-hidden="true">{pendingCount}</span>
                <span className="visually-hidden">{pendingCount} pending</span>
              </span>
            </div>
            <div className={styles.actions}>
              {sources.length > 1 && (
                <label className={styles.inlineFilter}>
                  <span className="visually-hidden">Filter by source platform</span>
                  <select
                    className={styles.select}
                    value={sourceFilter}
                    onChange={(event) => setSourceFilter(event.target.value)}
                  >
                    <option value="all">All sources ({items.length})</option>
                    {sources.map((src) => (
                      <option key={src} value={src}>
                        {src}
                      </option>
                    ))}
                  </select>
                </label>
              )}
              <Button
                aria-label="Refresh"
                variant="quiet"
                disabled={inbox.isFetching}
                onClick={() => void inbox.refetch()}
              >
                <RotateIcon size={19} />
              </Button>
            </div>
          </div>

          {inbox.isError ? (
            <p className={styles.error} role="alert">
              {describePersonalError(inbox.error)}
            </p>
          ) : inbox.isLoading ? (
            <p className={styles.muted}>Loading pending proposals…</p>
          ) : filtered.length === 0 ? (
            <p className={styles.empty}>
              {sourceFilter === 'all'
                ? 'No pending proposals.'
                : 'No proposals from this source.'}
            </p>
          ) : (
            <ul className={ui.list} aria-label="Pending proposal list">
              {filtered.map((item) => {
                const active = item.token === selected?.token;
                return (
                  <li key={item.token}>
                    <button
                      type="button"
                      className={ui.proposal}
                      aria-current={active ? 'true' : undefined}
                      onClick={() => {
                        setSelectedToken(item.token);
                        setEditing(false);
                        setEditForm(null);
                        setActionError(null);
                      }}
                    >
                      <strong>{item.title}</strong>
                      <small>
                        {item.projectId ?? 'Workspace'} ·{' '}
                        {new Date(item.createdAt).toLocaleDateString(undefined, {
                          month: 'short',
                          day: 'numeric',
                        })}
                      </small>
                    </button>
                  </li>
                );
              })}
            </ul>
          )}
        </div>
        {selected && !inbox.isError && (
          <div className={ui.reader} key={selected.token} aria-label="Selected proposal detail">
            <div className={ui.status}>
              <span>{selected.status === 'pending' ? 'Pending review' : selected.status}</span>
              <time dateTime={selected.createdAt}>
                {new Date(selected.createdAt).toLocaleDateString(undefined, {
                  dateStyle: 'medium',
                })}
              </time>
            </div>
            {editing && editForm ? (
              <form
                className={styles.stack}
                onSubmit={(event) => {
                  event.preventDefault();
                  submitAdopt(true);
                }}
              >
                <label className={styles.field}>
                  <span className={styles.fieldLabel}>Title</span>
                  <input
                    className={styles.input}
                    value={editForm.title}
                    onChange={(event) =>
                      setEditForm({ ...editForm, title: event.target.value })
                    }
                    required
                  />
                </label>
                <label className={styles.field}>
                  <span className={styles.fieldLabel}>Summary</span>
                  <input
                    className={styles.input}
                    value={editForm.summary}
                    onChange={(event) =>
                      setEditForm({ ...editForm, summary: event.target.value })
                    }
                    required
                  />
                </label>
                <div className={styles.inboxFormRow}>
                  <label className={styles.field}>
                    <span className={styles.fieldLabel}>Knowledge type</span>
                    <select
                      className={styles.select}
                      value={editForm.knowledgeType}
                      onChange={(event) =>
                        setEditForm({
                          ...editForm,
                          knowledgeType: event.target.value as KnowledgeType,
                        })
                      }
                    >
                      {KNOWLEDGE_TYPES.map((type) => (
                        <option key={type} value={type}>
                          {type}
                        </option>
                      ))}
                    </select>
                  </label>
                  <label className={styles.field}>
                    <span className={styles.fieldLabel}>Importance</span>
                    <select
                      className={styles.select}
                      value={editForm.importance}
                      onChange={(event) =>
                        setEditForm({
                          ...editForm,
                          importance: event.target.value as Importance,
                        })
                      }
                    >
                      {IMPORTANCE_LEVELS.map((level) => (
                        <option key={level} value={level}>
                          {level}
                        </option>
                      ))}
                    </select>
                  </label>
                </div>
                <div className={styles.inboxFormRow}>
                  <label className={styles.field}>
                    <span className={styles.fieldLabel}>Project ID (optional)</span>
                    <input
                      className={styles.input}
                      value={editForm.projectId}
                      placeholder="Workspace-wide if empty"
                      onChange={(event) =>
                        setEditForm({ ...editForm, projectId: event.target.value })
                      }
                    />
                  </label>
                  <label className={styles.field}>
                    <span className={styles.fieldLabel}>Tags (comma-separated)</span>
                    <input
                      className={styles.input}
                      value={editForm.tags}
                      onChange={(event) =>
                        setEditForm({ ...editForm, tags: event.target.value })
                      }
                    />
                  </label>
                </div>
                <label className={styles.field}>
                  <span className={styles.fieldLabel}>Markdown content</span>
                  <textarea
                    className={styles.textarea}
                    rows={8}
                    value={editForm.content}
                    onChange={(event) =>
                      setEditForm({ ...editForm, content: event.target.value })
                    }
                    required
                  />
                </label>
                <div className={styles.actions}>
                  <Button type="submit" variant="solid" disabled={busy}>
                    {adopt.isPending ? 'Adopting…' : 'Adopt edited draft & review'}
                  </Button>
                  <Button type="button" variant="quiet" disabled={busy} onClick={cancelEdit}>
                    Cancel edit
                  </Button>
                </div>
              </form>
            ) : (
              <>
                <h3 className={ui.title}>{selected.title}</h3>
                <div className={ui.metadata}>
                  <ProjectsIcon size={18} /> {selected.projectId ?? 'Workspace'}
                  <span>·</span>
                  {selected.knowledgeType.replace(/_/g, ' ')}
                  <span>·</span>
                  {selected.importance} priority
                </div>
                <div className={ui.copy}>
                  <h4>Proposed memory</h4>
                  {selected.summary.trim() !== selected.content.trim() && (
                    <p>{selected.summary}</p>
                  )}
                  <div aria-label="Proposed markdown content">
                    <MarkdownView markdown={selected.content} />
                  </div>
                  <div className={ui.tags}>
                    {selected.tags.map((tag) => (
                      <span key={tag}>#{tag}</span>
                    ))}
                  </div>
                </div>
              </>
            )}
            <details className={ui.source}>
              <summary>
                Source details <span>{formatSourceLabel(selected)}</span>
              </summary>
              <p>
                Integration <code>{selected.integrationId}</code>
              </p>
              <p>Created {new Date(selected.createdAt).toLocaleString()}</p>
            </details>
            {!editing && (
              <div className={ui.decision}>
                <p>You’ll review the draft before publishing.</p>
                <div className={styles.actions}>
                  <button
                    className={ui.primary}
                    disabled={busy}
                    onClick={() => submitAdopt(false)}
                  >
                    {adopt.isPending ? 'Preparing review…' : 'Adopt & review'}
                  </button>
                  <Button variant="ghost" disabled={busy} onClick={beginEdit}>
                    Edit before adopting
                  </Button>
                  <Button variant="quiet" disabled={busy} onClick={handleDiscard}>
                    {discard.isPending ? 'Rejecting…' : 'Reject & discard'}
                  </Button>
                </div>
              </div>
            )}
          </div>
        )}
      </section>

      {approval && (
        <ApprovalDialog
          proposal={approval}
          onClose={() => {
            setApproval(null);
            void inbox.refetch();
          }}
          onPublished={(saved) => {
            setPublished(saved);
            void inbox.refetch();
          }}
        />
      )}
    </div>
  );
}
