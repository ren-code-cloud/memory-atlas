import { useState, type FormEvent } from 'react';
import { Button } from '@/components/atoms/Button/Button';
import { MarkdownView } from '@/features/archive/markdown';
import {
  clearArchiveLog,
  readArchiveLog,
  removeArchiveEntry,
  type ArchivedEntry,
} from './archiveLog';
import { describePersonalError } from './api';
import { ApprovalDialog } from './ApprovalDialog';
import { useHistoryQuery, useRestoreFromArchive } from './queries';
import { RequireRepository } from './RequireRepository';
import type { ProposalView } from './types';
import styles from './personal.module.css';

export function ArchiveView() {
  return (
    <RequireRepository>
      <ArchiveBody />
    </RequireRepository>
  );
}

function ArchiveBody() {
  const [entries, setEntries] = useState<ArchivedEntry[]>(() => readArchiveLog());
  const [lookup, setLookup] = useState<{ id: string; revision: number } | null>(null);
  const [lookupId, setLookupId] = useState('');
  const [lookupRevision, setLookupRevision] = useState('');
  const [restoreRevision, setRestoreRevision] = useState('');
  const [approval, setApproval] = useState<ProposalView | null>(null);
  const [archivedId, setArchivedId] = useState<string | null>(null);
  const history = useHistoryQuery(lookup?.id ?? null, lookup?.revision ?? null);
  const restore = useRestoreFromArchive();

  const refresh = () => setEntries(readArchiveLog());

  const restoreFrom = (id: string, head: number, revision: number) => {
    setArchivedId(id);
    restore.mutate(
      { id, head, restore: revision },
      { onSuccess: (proposal) => setApproval(proposal) },
    );
  };

  const submitLookup = (event: FormEvent) => {
    event.preventDefault();
    const revision = Number(lookupRevision);
    if (lookupId.trim().length === 0 || !Number.isInteger(revision) || revision < 1) return;
    setLookup({ id: lookupId.trim(), revision });
    setRestoreRevision(String(Math.max(1, revision - 1)));
  };

  return (
    <div className={styles.view}>
      <section className={styles.panel} aria-labelledby="archive-session">
        <div className={styles.panelHeader}>
          <h2 id="archive-session" className={styles.panelTitle}>
            Archived in this session
          </h2>
          <span className={styles.pill}>{entries.length}</span>
        </div>
        <p className={styles.notice}>
          Only memories archived during this browser session appear here. To inspect or
          restore an older memory after reloading, use the lookup below.
        </p>
        {entries.length === 0 ? (
          <p className={styles.empty}>Nothing archived from this session yet.</p>
        ) : (
          <ul className={styles.list}>
            {entries.map((entry) => (
              <li key={entry.id}>
                <div className={styles.listItem}>
                  <span className={styles.itemTitle}>
                    <span>{entry.title}</span>
                    <span className={styles.tag}>rev {entry.revision}</span>
                  </span>
                  <span className={styles.itemMeta}>
                    <span>{new Date(entry.archivedAt).toLocaleString()}</span>
                    <span className={styles.inlineCode}>{entry.id}</span>
                  </span>
                  <div className={styles.actions}>
                    <Button
                      variant="quiet"
                      onClick={() => {
                        setLookup({ id: entry.id, revision: entry.revision });
                        setRestoreRevision(String(Math.max(1, entry.revision - 1)));
                      }}
                    >
                      Browse history
                    </Button>
                    <Button
                      variant="ghost"
                      disabled={restore.isPending}
                      onClick={() =>
                        restoreFrom(entry.id, entry.revision, Math.max(1, entry.revision - 1))
                      }
                    >
                      Restore previous revision
                    </Button>
                    <Button
                      variant="quiet"
                      onClick={() => {
                        removeArchiveEntry(entry.id);
                        refresh();
                      }}
                    >
                      Forget
                    </Button>
                  </div>
                </div>
              </li>
            ))}
          </ul>
        )}
        {entries.length > 0 && (
          <div className={styles.actions}>
            <Button
              variant="quiet"
              onClick={() => {
                clearArchiveLog();
                refresh();
              }}
            >
              Clear session archive list
            </Button>
          </div>
        )}
        {restore.isError && (
          <p className={styles.error} role="alert">
            {describePersonalError(restore.error)}
          </p>
        )}
      </section>

      <section className={styles.panel} aria-labelledby="archive-lookup">
        <h2 id="archive-lookup" className={styles.panelTitle}>
          Browse any authorized memory
        </h2>
        <form className={styles.filterBar} onSubmit={submitLookup}>
          <label className={styles.field}>
            <span className={styles.fieldLabel}>Memory id</span>
            <input
              name="memoryId"
              className={styles.input}
              value={lookupId}
              onChange={(event) => setLookupId(event.target.value)}
            />
          </label>
          <label className={styles.field}>
            <span className={styles.fieldLabel}>Revision</span>
            <input
              name="lookupRevision"
              className={styles.input}
              type="number"
              min={1}
              value={lookupRevision}
              onChange={(event) => setLookupRevision(event.target.value)}
            />
          </label>
          <Button type="submit" variant="solid">
            Load revision
          </Button>
        </form>

        {lookup && history.isLoading && <p className={styles.muted}>Loading…</p>}
        {lookup && history.isError && (
          <p className={styles.error} role="alert">
            {describePersonalError(history.error)}
          </p>
        )}
        {lookup && history.data && (
          <div className={styles.stack}>
            <h3 className={styles.panelTitle}>{history.data.title}</h3>
            <div className={styles.tags}>
              <span className={styles.tag}>{history.data.lifecycle}</span>
              <span className={styles.tag}>rev {history.data.revision}</span>
              <span className={styles.tag}>{history.data.knowledgeType}</span>
            </div>
            <div className={styles.markdown}>
              <MarkdownView markdown={history.data.content} />
            </div>
            <div className={styles.filterBar}>
              <label className={styles.field}>
                <span className={styles.fieldLabel}>Revision to restore</span>
                <input
                  name="restoreRevision"
                  className={styles.input}
                  type="number"
                  min={1}
                  value={restoreRevision}
                  onChange={(event) => setRestoreRevision(event.target.value)}
                />
              </label>
              <Button
                variant="solid"
                disabled={restore.isPending}
                onClick={() =>
                  restoreFrom(
                    history.data.id,
                    history.data.revision,
                    Number(restoreRevision),
                  )
                }
              >
                {restore.isPending ? 'Preparing…' : 'Prepare restore'}
              </Button>
            </div>
          </div>
        )}
      </section>

      {approval && (
        <ApprovalDialog
          proposal={approval}
          onClose={() => setApproval(null)}
          onPublished={() => {
            if (archivedId) {
              removeArchiveEntry(archivedId);
              refresh();
            }
          }}
        />
      )}
    </div>
  );
}
