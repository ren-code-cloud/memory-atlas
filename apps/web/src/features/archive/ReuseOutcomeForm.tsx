import { useState } from 'react';
import { apiFetch } from '@/lib/apiBase';
import styles from './reuseOutcomeForm.module.css';

/** Optional reuse evidence for a delivered Memory; never mutates Memory. */

const OUTCOMES = ['useful', 'partially_useful', 'not_useful', 'incorrect', 'outdated'] as const;
const ACTIONS = ['used_as_is', 'adapted', 'not_used'] as const;

export interface DeliveredNote {
  fingerprint: string;
  memoryIds: string[];
}

/** Parses delivery-note metadata only. */
export function parseDeliveredNote(content: string): DeliveredNote | null {
  if (!content.startsWith('[memory-atlas] delivered reference context:')) return null;
  const ids = /ids=([0-9a-fA-F,-]+)/.exec(content)?.[1]
    ?.split(',')
    .filter((id) => /^[0-9a-fA-F-]{36}$/.test(id)) ?? [];
  if (ids.length === 0) return null;
  const fingerprint = /fingerprint=sha256:([a-f0-9]{8})/.exec(content)?.[1] ?? '';
  return { fingerprint, memoryIds: ids };
}

export function ReuseOutcomeForm({
  sessionId,
  memoryId,
}: {
  sessionId: string;
  memoryId: string;
}) {
  const [outcome, setOutcome] = useState<string>('useful');
  const [action, setAction] = useState<string>('not_used');
  const [note, setNote] = useState('');
  const [state, setState] = useState<'idle' | 'busy' | 'done' | 'conflict' | 'error'>('idle');

  if (state === 'done') {
    return <p className={styles.done}>Outcome recorded — thank you. Nothing else changed.</p>;
  }

  const submit = async (): Promise<void> => {
    setState('busy');
    try {
      await apiFetch(`/api/memories/${memoryId}/reuse-feedback`, {
        method: 'POST',
        body: JSON.stringify({
          sessionId,
          outcome,
          reuseAction: action,
          actor: 'human',
          ...(note.trim().length > 0 ? { note } : {}),
        }),
      });
      setState('done');
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      setState(message.includes('409') || message.toLowerCase().includes('conflict') ? 'conflict' : 'error');
    }
  };

  return (
    <div className={styles.form}>
      <label className={styles.field}>
        Outcome
        <select value={outcome} onChange={(event) => setOutcome(event.target.value)} disabled={state === 'busy'}>
          {OUTCOMES.map((value) => <option key={value} value={value}>{value.replace(/_/g, ' ')}</option>)}
        </select>
      </label>
      <label className={styles.field}>
        Action
        <select value={action} onChange={(event) => setAction(event.target.value)} disabled={state === 'busy'}>
          {ACTIONS.map((value) => <option key={value} value={value}>{value.replace(/_/g, ' ')}</option>)}
        </select>
      </label>
      <label className={`${styles.field} ${styles.noteField}`}>
        Note (optional)
        <input
          value={note}
          maxLength={500}
          placeholder="Optional — what happened?"
          onChange={(event) => setNote(event.target.value)}
          disabled={state === 'busy'}
        />
      </label>
      <button type="button" className={styles.submit} onClick={() => void submit()} disabled={state === 'busy'}>
        Record outcome
      </button>
      {state === 'conflict' && (
        <span className={styles.status} role="status">Already recorded earlier — no duplicate created.</span>
      )}
      {state === 'error' && (
        <span className={styles.error} role="alert">Could not record the outcome. The session is unaffected.</span>
      )}
    </div>
  );
}
