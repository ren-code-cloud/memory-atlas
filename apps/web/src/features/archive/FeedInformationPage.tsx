import { useEffect, useState, type FormEvent } from 'react';
import { useQueryClient } from '@tanstack/react-query';
import { createFedNote, archiveKeys, type RawRecordView } from './api';
import { SessionUnderstanding } from './TopicReviewPanel';
import styles from './FeedInformationPage.module.css';

interface FedItem {
  sessionId: string;
  title: string;
  record: RawRecordView;
}

export function FeedInformationPage({ onBack }: { onBack: () => void }) {
  const queryClient = useQueryClient();
  const [title, setTitle] = useState('');
  const [content, setContent] = useState('');
  const [fedItem, setFedItem] = useState<FedItem | null>(null);
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    function closeOnEscape(event: KeyboardEvent): void {
      if (event.key === 'Escape') onBack();
    }
    window.addEventListener('keydown', closeOnEscape);
    return () => window.removeEventListener('keydown', closeOnEscape);
  }, [onBack]);

  async function onSubmit(event: FormEvent<HTMLFormElement>): Promise<void> {
    event.preventDefault();
    if (submitting || content.trim().length === 0) return;
    setSubmitting(true);
    setError(null);
    try {
      const result = await createFedNote({ title, content });
      const record = result.records[0];
      if (!record) throw new Error('Atlas did not return the saved source note.');
      setFedItem({ sessionId: result.session.id, title: result.session.title, record });
      setContent('');
      setTitle('');
      void queryClient.invalidateQueries({ queryKey: archiveKeys.sessions() });
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught));
    } finally {
      setSubmitting(false);
    }
  }

  return (
    <div className={styles.overlay} onMouseDown={onBack}>
    <section
      className={styles.page}
      role="dialog"
      aria-modal="true"
      aria-labelledby="feed-title"
      onMouseDown={(event) => event.stopPropagation()}
    >
      <header className={styles.header}>
        <div>
          <p className={styles.eyebrow}>Memory Atlas · anytime capture</p>
          <h1 id="feed-title">Feed information</h1>
          <p className={styles.sub}>
            Share a fact, decision, preference, lesson, or procedure. Atlas will look for
            something useful to remember and ask before adding a durable memory.
          </p>
        </div>
        <button type="button" className={styles.back} onClick={onBack}>Close</button>
      </header>

      {!fedItem ? (
        <form className={styles.form} onSubmit={(event) => void onSubmit(event)}>
          <label className={styles.label}>
            <span>Short label <span className={styles.optional}>(optional)</span></span>
            <input
              value={title}
              onChange={(event) => setTitle(event.target.value)}
              maxLength={500}
              placeholder="For example: API design preference"
            />
          </label>
          <label className={styles.label}>
            <span>What would you like Atlas to consider remembering?</span>
            <textarea
              value={content}
              onChange={(event) => setContent(event.target.value)}
              required
              maxLength={100_000}
              rows={9}
              placeholder="Write or paste information here…"
            />
          </label>
          <p className={styles.privacy}>
            The submitted note is retained in Capture Archive as source evidence. Any suggested
            memory remains a draft until you approve it.
          </p>
          {error && <p className={styles.error} role="alert">Could not submit: {error}</p>}
          <div className={styles.actions}>
            <button type="submit" className={styles.submit} disabled={submitting || !content.trim()}>
              {submitting ? 'Sending to Atlas…' : 'Ask Atlas to consider it'}
            </button>
          </div>
        </form>
      ) : (
        <section className={styles.review} aria-live="polite">
          <div className={styles.source}>
            <span className={styles.sourceLabel}>Your source note</span>
            <h2>{fedItem.title}</h2>
            <p>{fedItem.record.content}</p>
          </div>
          <SessionUnderstanding
            key={fedItem.sessionId}
            sessionId={fedItem.sessionId}
            projectId={null}
            records={[fedItem.record]}
            autoRun
          />
          <button type="button" className={styles.submit} onClick={() => setFedItem(null)}>
            Feed another item
          </button>
        </section>
      )}
    </section>
    </div>
  );
}
