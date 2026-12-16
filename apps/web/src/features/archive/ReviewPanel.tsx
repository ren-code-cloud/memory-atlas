import { useState } from 'react';
import { useQueryClient } from '@tanstack/react-query';
import {
  recordDecision,
  archiveKeys,
  DOMAIN_MEMORY_TYPES,
  IMPORTANCE_LEVELS,
  type MemoryCandidate,
  type MemoryProposal,
  type RawRecordView,
} from './api';
import styles from './ReviewPanel.module.css';

interface ReviewPanelProps {
  sessionId: string;
  providerModel: string;
  candidates: MemoryCandidate[];
  records: RawRecordView[];
}

/** Legacy extraction review. Candidates remain transient until approved. */
export function ReviewPanel({ sessionId, providerModel, candidates, records }: ReviewPanelProps) {
  const queryClient = useQueryClient();
  const [drafts, setDrafts] = useState<Record<string, MemoryProposal>>({});
  const [outcomes, setOutcomes] = useState<
    Record<string, { state: 'approved' | 'rejected' | 'error'; message?: string }>
  >({});
  const [pendingId, setPendingId] = useState<string | null>(null);

  const valid = candidates.filter((entry) => entry.status === 'valid' && entry.proposal !== null);
  const rejected = candidates.filter((entry) => entry.status === 'rejected');

  function draftOf(candidate: MemoryCandidate): MemoryProposal {
    const id = candidate.proposal!.id;
    if (!drafts[id]) drafts[id] = structuredClone(candidate.proposal!);
    return drafts[id];
  }

  function update(id: string, patch: Partial<MemoryProposal>): void {
    setDrafts((current) => ({ ...current, [id]: { ...structuredClone(current[id]), ...patch } }));
  }

  async function onApprove(candidate: MemoryCandidate): Promise<void> {
    const proposal = draftOf(candidate);
    const id = proposal.id;
    setPendingId(id);
    try {
      await recordDecision(sessionId, {
        candidateId: id,
        decision: 'approved',
        proposal,
      });
      setOutcomes((current) => ({ ...current, [id]: { state: 'approved' } }));
      void queryClient.invalidateQueries({ queryKey: archiveKeys.all });
      void queryClient.invalidateQueries({ queryKey: ['memories'] });
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      setOutcomes((current) => ({ ...current, [id]: { state: 'error', message } }));
    } finally {
      setPendingId(null);
    }
  }

  async function onReject(candidate: MemoryCandidate): Promise<void> {
    const id = candidate.proposal!.id;
    setPendingId(id);
    try {
      await recordDecision(sessionId, { candidateId: id, decision: 'rejected' });
      setOutcomes((current) => ({ ...current, [id]: { state: 'rejected' } }));
      void queryClient.invalidateQueries({ queryKey: archiveKeys.all });
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      setOutcomes((current) => ({ ...current, [id]: { state: 'error', message } }));
    } finally {
      setPendingId(null);
    }
  }

  if (valid.length === 0 && rejected.length === 0) {
    return <p className={styles.empty}>No candidates produced by this extraction.</p>;
  }

  return (
    <div className={styles.panel}>
      <p className={styles.metaLine}>
        extraction by <code>{providerModel}</code> · candidates are NOT memories until you
        approve · sources are read-only evidence
      </p>

      {rejected.map((candidate) => (
        <div key={candidate.rejections.map((r) => r.rule).join('|')} className={`${styles.card} ${styles.rejectedCard}`}>
          <span className={styles.rejectedBadge}>rejected at extraction</span>
          <ul className={styles.rejectionList}>
            {candidate.rejections.map((rejection, index) => (
              <li key={index}>
                [{rejection.stage}] {rejection.rule}: {rejection.detail}
              </li>
            ))}
          </ul>
        </div>
      ))}

      {valid.map((candidate, index) => {
        const proposal = draftOf(candidate);
        const outcome = outcomes[proposal.id];
        const busy = pendingId === proposal.id;
        return (
          <article key={proposal.id} className={styles.card} aria-label={`Candidate ${index + 1}`}>
            <header className={styles.cardHead}>
              <span className={styles.candidateNo}>Candidate #{index + 1}</span>
              {outcome?.state === 'approved' && (
                <span className={styles.approvedBadge}>✓ approved · durable memory</span>
              )}
              {outcome?.state === 'rejected' && (
                <span className={styles.rejectedBadge}>✕ rejected — nothing was stored</span>
              )}
              {outcome?.state === 'error' && (
                <span className={styles.errorBadge} role="alert">{outcome.message}</span>
              )}
            </header>

            {outcome?.state === 'approved' || outcome?.state === 'rejected' ? (
              <p className={styles.settled}>
                {outcome.state === 'approved'
                  ? 'This knowledge is now an active Memory (embedded for recall). Provenance preserved.'
                  : 'Discarded in this review session; it may be re-extracted any time.'}
              </p>
            ) : (
              <>
                <div className={styles.grid}>
                  <label className={styles.field}>
                    <span>Type</span>
                    <select
                      value={proposal.type}
                      onChange={(event) => update(proposal.id, { type: event.target.value })}
                      disabled={busy}
                    >
                      {DOMAIN_MEMORY_TYPES.map((type) => (
                        <option key={type} value={type}>{type}</option>
                      ))}
                    </select>
                  </label>
                  <label className={styles.field}>
                    <span>Importance</span>
                    <select
                      value={proposal.importance}
                      onChange={(event) => update(proposal.id, { importance: event.target.value })}
                      disabled={busy}
                    >
                      {IMPORTANCE_LEVELS.map((level) => (
                        <option key={level} value={level}>{level}</option>
                      ))}
                    </select>
                  </label>
                  <label className={styles.field}>
                    <span>Confidence</span>
                    <input value={`${Math.round(proposal.confidence * 100)}%`} readOnly />
                  </label>
                </div>

                <label className={styles.field}>
                  <span>Title</span>
                  <input
                    value={proposal.title}
                    onChange={(event) => update(proposal.id, { title: event.target.value })}
                    disabled={busy}
                  />
                </label>

                <label className={styles.field}>
                  <span>Summary</span>
                  <textarea
                    rows={2}
                    value={proposal.summary}
                    onChange={(event) => update(proposal.id, { summary: event.target.value })}
                    disabled={busy}
                  />
                </label>

                <details className={styles.contentDetails}>
                  <summary>Full content</summary>
                  <textarea
                    rows={4}
                    value={proposal.content}
                    onChange={(event) => update(proposal.id, { content: event.target.value })}
                    disabled={busy}
                  />
                </details>

                <label className={styles.field}>
                  <span>Tags (comma separated)</span>
                  <input
                    value={proposal.tags.join(', ')}
                    onChange={(event) =>
                      update(proposal.id, {
                        tags: event.target.value.split(',').map((tag) => tag.trim()).filter(Boolean),
                      })
                    }
                    disabled={busy}
                  />
                </label>

                <fieldset className={styles.provenance}>
                  <legend>Source evidence ({proposal.sources.length}) — read-only</legend>
                  <ul>
                    {proposal.sources.map((source) => {
                      const record = records.find((entry) => entry.id === source.recordId);
                      return (
                        <li key={source.id}>
                          {record ? (
                            <span>
                              <strong className={styles[record.author]}>
                                {record.author === 'human' ? 'You' : record.author === 'agent' ? 'OpenCode' : 'Atlas'}
                              </strong>{' '}
                              record #{record.sequence}: “{record.content.slice(0, 160)}
                              {record.content.length > 160 ? '…' : ''}”
                            </span>
                          ) : (
                            <span className={styles.unresolved}>
                              record {source.recordId ?? '?'} (not in this session)
                            </span>
                          )}
                        </li>
                      );
                    })}
                  </ul>
                </fieldset>

                <div className={styles.actions}>
                  <button
                    type="button"
                    className={styles.approve}
                    disabled={busy}
                    onClick={() => void onApprove(candidate)}
                  >
                    {busy ? 'Approving…' : 'Approve'}
                  </button>
                  <button
                    type="button"
                    className={styles.reject}
                    disabled={busy}
                    onClick={() => void onReject(candidate)}
                  >
                    Reject
                  </button>
                  <span className={styles.origin}>
                    origin: {proposal.origin} · extracted by {providerModel}
                  </span>
                </div>
              </>
            )}
          </article>
        );
      })}
    </div>
  );
}
