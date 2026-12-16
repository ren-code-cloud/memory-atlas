import { useState } from 'react';
import { useQueryClient } from '@tanstack/react-query';
import {
  archiveKeys,
  extractForSession,
  useSessionQuery,
  useSessionReconstructionQuery,
  useSessionsQuery,
  type ExtractionOutcome,
  type RawRecordView,
  type SessionSummary,
} from './api';
import { ReviewPanel } from './ReviewPanel';
import { SessionUnderstanding } from './TopicReviewPanel';
import { parseDeliveredNote, ReuseOutcomeForm } from './ReuseOutcomeForm';
import styles from './ArchiveView.module.css';

const AUTHOR_LABEL: Record<string, string> = {
  human: 'You',
  agent: 'OpenCode',
  system: 'Atlas',
};

function formatWhen(iso: string): string {
  const date = new Date(iso);
  return date.toLocaleString(undefined, {
    month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit',
  });
}

function StatusBadge({ status }: { status: SessionSummary['understandingStatus'] }) {
  return (
    <span className={`${styles.status} ${styles[status]}`}>
      {status === 'pending' ? 'captured · not yet understood'
        : status === 'understood' ? 'understood'
        : 'understanding failed'}
    </span>
  );
}

function Transcript({ sessionId }: { sessionId: string }) {
  const detail = useSessionQuery(sessionId);
  if (detail.isLoading) return <p className={styles.loading}>Loading records…</p>;
  if (detail.isError) return <p className={styles.error}>Could not load records.</p>;
  const records = detail.data?.records ?? [];
  if (records.length === 0) {
    return (
      <>
        <ReconstructedSession sessionId={sessionId} />
        <p className={styles.empty}>No records stored for this session.</p>
      </>
    );
  }
  return (
    <>
      <ReconstructedSession sessionId={sessionId} />
      <ol className={styles.records} aria-label="Raw records in capture order">
        {records.map((record) => (
          <li key={record.id} className={styles.record}>
            <span className={`${styles.author} ${styles[record.author]}`}>
              {AUTHOR_LABEL[record.author] ?? record.author}
            </span>
            <div className={styles.recordBody}>
              {record.author === 'system' ? (
                <>
                  <em className={styles.systemNote}>{record.content}</em>
                  {parseDeliveredNote(record.content) !== null && (
                    <details className={styles.reuseDisclosure}>
                      <summary>Was the delivered knowledge useful? (optional)</summary>
                      {(parseDeliveredNote(record.content)?.memoryIds ?? []).map((memoryId) => (
                        <div key={memoryId} className={styles.reuseRow}>
                          <code className={styles.reuseMemoryId}>{memoryId.slice(0, 13)}…</code>
                          <ReuseOutcomeForm sessionId={sessionId} memoryId={memoryId} />
                        </div>
                      ))}
                    </details>
                  )}
                </>
              ) : (
                <p className={styles.content}>{record.content}</p>
              )}
              <time className={styles.occurredAt}>{formatWhen(record.occurredAt)}</time>
            </div>
            <span className={styles.seq}>#{record.sequence}</span>
          </li>
        ))}
      </ol>
      {detail.data && (
        <ExtractAndReview
          sessionId={sessionId}
          status={detail.data.session.understandingStatus}
          records={detail.data.records}
        />
      )}

      <SessionUnderstanding
        sessionId={sessionId}
        projectId={detail.data?.session.projectId ?? null}
        records={detail.data?.records ?? []}
      />
    </>
  );
}

function ReconstructedSession({ sessionId }: { sessionId: string }) {
  const reconstruction = useSessionReconstructionQuery(sessionId);
  if (reconstruction.isLoading) return <p className={styles.loading}>Reconstructing conversation…</p>;
  if (reconstruction.isError) return <p className={styles.error}>Could not reconstruct this conversation.</p>;
  const data = reconstruction.data;
  if (!data) return null;
  return (
    <details className={styles.reconstruction}>
      <summary>Reconstructed conversation</summary>
      <p className={styles.reconstructionHint}>
        {data.counts.conversation} conversation message{data.counts.conversation === 1 ? '' : 's'} ·{' '}
        {data.counts.technical} technical record{data.counts.technical === 1 ? '' : 's'} ·{' '}
        {data.counts.systemNotes} system note{data.counts.systemNotes === 1 ? '' : 's'}
      </p>
      {!data.conversationAvailable && <p className={styles.empty}>No dialogue was captured for this session.</p>}
      <ol className={styles.reconstructedEntries} aria-label="Reconstructed conversation entries">
        {data.entries.map((entry) => (
          <li key={entry.recordId} className={`${styles.reconstructedEntry} ${styles[entry.layer]}`}>
            <span className={styles.reconstructedSpeaker}>{entry.speaker}</span>
            <p>{entry.content}</p>
            <time dateTime={entry.occurredAt}>{formatWhen(entry.occurredAt)}</time>
          </li>
        ))}
      </ol>
    </details>
  );
}

function ExtractAndReview({
  sessionId,
  status,
  records,
}: {
  sessionId: string;
  status: SessionSummary['understandingStatus'];
  records: RawRecordView[];
}) {
  const queryClient = useQueryClient();
  const [extracting, setExtracting] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [outcome, setOutcome] = useState<ExtractionOutcome | null>(null);

  async function onExtract(): Promise<void> {
    if (extracting) return;
    setExtracting(true);
    setError(null);
    try {
      const result = await extractForSession(sessionId, status === 'pending');
      setOutcome(result);
      void queryClient.invalidateQueries({ queryKey: archiveKeys.sessions() });
      void queryClient.invalidateQueries({ queryKey: archiveKeys.sessionDetails() });
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught));
    } finally {
      setExtracting(false);
    }
  }

  return (
    <section className={styles.reviewZone}>
      <div className={styles.extractBar}>
        <button
          type="button"
          className={styles.extractButton}
          onClick={() => void onExtract()}
          disabled={extracting}
        >
          {extracting
            ? 'Extracting…'
            : status === 'pending'
              ? 'Extract memories'
              : 'Re-extract memories'}
        </button>
        <span className={styles.extractHint}>
          {status === 'pending'
            ? 'marks the session reviewed, then proposes memory candidates — nothing is stored until you approve'
            : 're-running extraction is safe: candidates are transient until approved'}
        </span>
      </div>

      {error && (
        <p className={styles.error} role="alert">
          Extraction failed: {error}
        </p>
      )}

      {outcome && (
        <ReviewPanel
          sessionId={sessionId}
          providerModel={`${outcome.meta.provider}/${outcome.meta.model}`}
          candidates={outcome.candidates}
          records={records}
        />
      )}
    </section>
  );
}

function SessionRow({ session }: { session: SessionSummary }) {
  const [open, setOpen] = useState(false);
  return (
    <li className={styles.row}>
      <button
        type="button"
        className={styles.summary}
        aria-expanded={open}
        onClick={() => setOpen((value) => !value)}
      >
        <span className={styles.when}>{formatWhen(session.startedAt)}</span>
        <span className={styles.tool}>{session.originTool ?? 'unknown'}</span>
        <StatusBadge status={session.understandingStatus} />
        <span className={styles.count}>
          {session.recordCount} {session.recordCount === 1 ? 'record' : 'records'}
        </span>
        <span className={styles.title}>{session.title}</span>
      </button>
      {open && (
        <div className={styles.expanded}>
          <p className={styles.ids}>
            atlas_session=<code>{session.id}</code>
          </p>
          <Transcript sessionId={session.id} />
        </div>
      )}
    </li>
  );
}

export function ArchiveView({ onBack }: { onBack: () => void }) {
  const sessions = useSessionsQuery();
  const totalRecords = (sessions.data ?? []).reduce((sum, entry) => sum + entry.recordCount, 0);

  return (
    <main className={styles.page}>
      <header className={styles.header}>
        <div>
          <h1>Capture Archive</h1>
          <p className={styles.sub}>
            Raw evidence of your AI work sessions — captured automatically.
            Durable, approved Memories live in Explore.
          </p>
        </div>
        <button type="button" className={styles.back} onClick={onBack}>
          ← Back to Atlas
        </button>
      </header>

      {sessions.isLoading && <p className={styles.loading}>Loading captured sessions…</p>}
      {sessions.isError && (
        <p className={styles.error}>
          Memory Atlas API unreachable — start it with <code>pnpm run api:start</code>.
        </p>
      )}
      {sessions.data && (
        <>
          <p className={styles.totals}>
            {sessions.data.length} captured session{sessions.data.length === 1 ? '' : 's'} ·{' '}
            {totalRecords} raw record{totalRecords === 1 ? '' : 's'}
          </p>
          {sessions.data.length === 0 ? (
            <p className={styles.empty}>
              Nothing captured yet. Run <code>opencode</code> normally and sessions will appear here.
            </p>
          ) : (
            <ul className={styles.list}>
              {sessions.data.map((session) => (
                <SessionRow key={session.id} session={session} />
              ))}
            </ul>
          )}
        </>
      )}
    </main>
  );
}
