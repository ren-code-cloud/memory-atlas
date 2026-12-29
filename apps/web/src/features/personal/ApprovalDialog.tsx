import { useMemo, useState } from 'react';
import { Button } from '@/components/atoms/Button/Button';
import { MarkdownView } from '@/features/archive/markdown';
import { describePersonalError } from './api';
import { useDecide, usePresent, usePublish, useResume } from './queries';
import type { PresentResponse, ProposalView, SavedResponse } from './types';
import styles from './personal.module.css';

interface ApprovalDialogProps {
  proposal: ProposalView;
  onClose: () => void;
  onPublished?: (saved: SavedResponse) => void;
}

function newKey(): string {
  try {
    return crypto.randomUUID();
  } catch {
    return `key-${Date.now()}-${Math.random().toString(16).slice(2)}`;
  }
}

/**
 * Explicit human approval. Present shows the exact change, decide commits the
 * human choice, publish settles it. Nothing happens without a click, and a
 * retry reuses the same idempotency key.
 */
export function ApprovalDialog({ proposal, onClose, onPublished }: ApprovalDialogProps) {
  const [presentation, setPresentation] = useState<PresentResponse | null>(null);
  const [operation, setOperation] = useState<string | null>(null);
  const [saved, setSaved] = useState<SavedResponse | null>(null);
  const [error, setError] = useState<string | null>(null);
  const key = useMemo(() => newKey(), []);
  const present = usePresent();
  const decide = useDecide();
  const publish = usePublish();
  const resume = useResume();
  const busy =
    present.isPending || decide.isPending || publish.isPending || resume.isPending;

  const presentAction = (action: 'approve' | 'reject') => {
    setError(null);
    present.mutate(
      { token: proposal.token, action },
      {
        onSuccess: (response) => setPresentation(response),
        onError: (failure) => setError(describePersonalError(failure)),
      },
    );
  };

  const confirmDecision = () => {
    if (!presentation) return;
    setError(null);
    decide.mutate(
      { token: proposal.token, decision: presentation.action, key },
      {
        onSuccess: (response) => setOperation(response.operation),
        onError: (failure) => setError(describePersonalError(failure)),
      },
    );
  };

  const publishNow = () => {
    setError(null);
    publish.mutate(proposal.token, {
      onSuccess: (response) => {
        setSaved(response);
        onPublished?.(response);
      },
      onError: (failure) => setError(describePersonalError(failure)),
    });
  };

  const resumeNow = () => {
    if (!operation) return;
    setError(null);
    resume.mutate(operation, {
      onSuccess: (response) => {
        setSaved(response);
        onPublished?.(response);
      },
      onError: (failure) => setError(describePersonalError(failure)),
    });
  };

  return (
    <div
      className={styles.modalBackdrop}
      role="presentation"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget && !busy) onClose();
      }}
    >
      <div
        className={styles.modal}
        role="dialog"
        aria-modal="true"
        aria-labelledby="approval-title"
      >
        <div className={styles.modalHeader}>
          <h3 id="approval-title" className={styles.modalTitle}>
            Review {proposal.lifecycle} memory
          </h3>
          <span className={styles.pill}>{proposal.state}</span>
        </div>

        <div className={styles.stack}>
          <h4 className={styles.panelTitle}>{proposal.title}</h4>
          <p className={styles.lede}>{proposal.summary}</p>
          <div className={styles.tags}>
            <span className={styles.tag}>{proposal.knowledgeType}</span>
            <span className={styles.tag}>{proposal.importance}</span>
            {proposal.tags.map((tag) => (
              <span key={tag} className={styles.tag}>
                {tag}
              </span>
            ))}
          </div>
          <p className={styles.muted}>
            Memory <span className={styles.inlineCode}>{proposal.memory}</span> revision{' '}
            {proposal.revision}
          </p>
          <div className={styles.markdown} aria-label="Exact proposed content">
            <MarkdownView markdown={proposal.content} />
          </div>
        </div>

        {presentation && (
          <div className={styles.stack}>
            <p className={styles.fieldLabel}>Exact presentation shown for this decision</p>
            <pre className={styles.presentation}>{presentation.presentation}</pre>
            <p className={styles.muted}>
              Challenge expires at{' '}
              {new Date(presentation.expires * 1000).toLocaleString()}.
            </p>
          </div>
        )}

        {(operation || saved) && (
          <div className={styles.banner}>
            <span>
              Decision committed. Operation{' '}
              <span className={styles.inlineCode}>{operation ?? 'settled'}</span>
            </span>
            {saved && (
              <span>
                Published revision {saved.revision} as{' '}
                <span className={styles.inlineCode}>{saved.memory}</span>
              </span>
            )}
          </div>
        )}

        {error && (
          <p className={styles.error} role="alert">
            {error}
          </p>
        )}

        <div className={styles.modalFooter}>
          <Button variant="quiet" disabled={busy} onClick={onClose}>
            Close
          </Button>
          {!saved && !presentation && (
            <>
              <Button variant="solid" disabled={busy} onClick={() => presentAction('approve')}>
                {present.isPending ? 'Preparing…' : 'Approve…'}
              </Button>
              <Button variant="ghost" disabled={busy} onClick={() => presentAction('reject')}>
                Reject…
              </Button>
            </>
          )}
          {presentation && operation === null && (
            <Button variant="solid" disabled={busy} onClick={confirmDecision}>
              {decide.isPending
                ? 'Committing…'
                : presentation.action === 'approve'
                  ? 'Confirm approval'
                  : 'Confirm rejection'}
            </Button>
          )}
          {operation && !saved && presentation?.action === 'approve' && (
            <>
              <Button variant="solid" disabled={busy} onClick={publishNow}>
                {publish.isPending ? 'Publishing…' : 'Publish now'}
              </Button>
              <Button variant="ghost" disabled={busy} onClick={resumeNow}>
                {resume.isPending ? 'Resuming…' : 'Resume publication'}
              </Button>
            </>
          )}
          {operation && !saved && presentation?.action === 'reject' && (
            <span className={styles.muted}>Rejected. Nothing will be published.</span>
          )}
        </div>
      </div>
    </div>
  );
}
