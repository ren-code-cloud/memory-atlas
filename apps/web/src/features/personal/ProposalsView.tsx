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
}: {
  onOpenMemory?: (memoryId: string) => void;
}) {
  return (
    <RequireRepository>
      <ProposalsInboxBody onOpenMemory={onOpenMemory} />
    </RequireRepository>
  );
}

function ProposalsInboxBody({
  onOpenMemory,
}: {
  onOpenMemory?: (memoryId: string) => void;
}) {
  const inbox = useAgentProposalsQuery(true);
  const adopt = useAdoptAgentProposal();
  const discard = useDiscardAgentProposal();

  const [selectedToken, setSelectedToken] = useState<string | null>(null);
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
  }, [filtered, selectedToken]);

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
        setNotice(`Proposal "${selected.title}" was rejected and discarded. Nothing was published.`);
      },
      onError: (failure) => {
        setActionError(describePersonalError(failure));
        void inbox.refetch();
      },
    });
  };

  return (
    <div className={styles.view}>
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

      <section className={styles.panel} aria-labelledby="proposal-inbox-heading">
        <div className={styles.panelHeader}>
          <div className={styles.row}>
            <h2 id="proposal-inbox-heading" className={styles.panelTitle}>
              Proposal queue
            </h2>
            <span
              className={`${styles.pill} ${pendingCount > 0 ? styles.pillWarn : styles.pillReady}`}
              aria-label={`${pendingCount} pending proposals`}
            >
              {pendingCount} pending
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
            <Button variant="quiet" disabled={inbox.isFetching} onClick={() => void inbox.refetch()}>
              {inbox.isFetching ? 'Refreshing…' : 'Refresh'}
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
            No pending agent proposals. When an assistant calls{' '}
            <span className={styles.inlineCode}>memory_propose</span>, drafts appear here for
            human review.
          </p>
        ) : (
          <div className={styles.inboxGrid}>
            <ul className={styles.list} aria-label="Pending proposal list">
              {filtered.map((item) => {
                const active = item.token === selected?.token;
                return (
                  <li key={item.token}>
                    <button
                      type="button"
                      className={`${styles.listItem} ${active ? styles.listItemActive : ''}`}
                      aria-current={active ? 'true' : undefined}
                      onClick={() => {
                        setSelectedToken(item.token);
                        setEditing(false);
                        setEditForm(null);
                        setActionError(null);
                      }}
                    >
                      <span className={styles.itemTitle}>
                        <span>{item.title}</span>
                        <span className={styles.tag}>{item.knowledgeType}</span>
                      </span>
                      <span className={styles.itemMeta}>
                        <span>source: {formatSourceLabel(item)}</span>
                        {item.projectId && <span>project {item.projectId}</span>}
                        <span>{new Date(item.createdAt).toLocaleString()}</span>
                      </span>
                      <span className={styles.snippet}>{item.summary}</span>
                    </button>
                  </li>
                );
              })}
            </ul>

            {selected && (
              <div className={styles.inboxDetail} aria-label="Selected proposal detail">
                <div className={styles.panelHeader}>
                  <div>
                    <p className={styles.eyebrow}>Source attribution</p>
                    <p className={styles.muted}>
                      Platform <span className={styles.inlineCode}>{formatSourceLabel(selected)}</span>{' '}
                      · Integration{' '}
                      <span className={styles.inlineCode}>{selected.integrationId}</span> · Created{' '}
                      {new Date(selected.createdAt).toLocaleString()}
                    </p>
                  </div>
                  <span className={styles.pill}>{selected.status}</span>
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
                  <div className={styles.stack}>
                    <h3 className={styles.panelTitle}>{selected.title}</h3>
                    <p className={styles.lede}>{selected.summary}</p>
                    <div className={styles.tags}>
                      <span className={styles.tag}>{selected.knowledgeType}</span>
                      <span className={styles.tag}>{selected.importance}</span>
                      {selected.projectId && (
                        <span className={styles.tag}>project:{selected.projectId}</span>
                      )}
                      {selected.tags.map((tag) => (
                        <span key={tag} className={styles.tag}>
                          {tag}
                        </span>
                      ))}
                    </div>
                    <div className={styles.markdown} aria-label="Proposed markdown content">
                      <MarkdownView markdown={selected.content} />
                    </div>
                    <div className={styles.actions}>
                      <Button variant="solid" disabled={busy} onClick={() => submitAdopt(false)}>
                        {adopt.isPending ? 'Preparing review…' : 'Adopt & review'}
                      </Button>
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
