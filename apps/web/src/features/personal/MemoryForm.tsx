import ui from './Compose.module.css';
import { ProjectField, readable } from './ProjectField';
import { useEffect, useMemo, useState } from 'react';
import { Button } from '@/components/atoms/Button/Button';
import { MarkdownView } from '@/features/archive/markdown';
import { describePersonalError } from './api';
import { useCreateProposal, useEditProposal } from './queries';
import {
  IMPORTANCE_LEVELS,
  KNOWLEDGE_TYPES,
  type DraftInput,
  type Importance,
  type KnowledgeType,
  type MemoryDetail,
  type ProposalView,
} from './types';
import styles from './personal.module.css';

interface MemoryFormProps {
  mode: 'create' | 'edit';
  initial?: MemoryDetail;
  onClose: () => void;
  onProposal: (proposal: ProposalView) => void;
}

interface FormState {
  title: string;
  summary: string;
  content: string;
  knowledgeType: KnowledgeType;
  importance: Importance;
  confidence: string;
  tags: string;
  featureIds: string;
  projectId: string;
}

function initialState(initial?: MemoryDetail): FormState {
  return {
    title: initial?.title ?? '',
    summary: initial?.summary ?? '',
    content: initial?.content ?? '',
    knowledgeType: initial?.knowledgeType ?? 'lesson',
    importance: initial?.importance ?? 'medium',
    confidence: initial === undefined ? '0.8' : String(initial.confidence),
    tags: initial?.tags.join(', ') ?? '',
    featureIds: initial?.featureIds.join(', ') ?? '',
    projectId: initial?.projectId ?? '',
  };
}

function splitList(value: string): string[] {
  return value
    .split(',')
    .map((entry) => entry.trim())
    .filter((entry) => entry.length > 0);
}

/** Prepare a creation or edit proposal. It never writes canonical memory. */
export function MemoryForm({ mode, initial, onClose, onProposal }: MemoryFormProps) {
  const [form, setForm] = useState<FormState>(() => initialState(initial));
  const [attempted, setAttempted] = useState(false);
  const [preview, setPreview] = useState(false);
  const create = useCreateProposal();
  const edit = useEditProposal(initial?.id ?? '');
  const mutation = mode === 'create' ? create : edit;
  const initialForm = useMemo(() => initialState(initial), [initial]);

  const tags = splitList(form.tags);
  const featureIds = splitList(form.featureIds);
  const confidence = Number(form.confidence);
  const problems: string[] = [];
  if (form.title.trim().length === 0 || form.title.length > 200) {
    problems.push('Title is required and limited to 200 characters.');
  }
  if (form.summary.trim().length === 0 || form.summary.length > 2000) {
    problems.push('Summary is required and limited to 2,000 characters.');
  }
  if (form.content.trim().length === 0 || form.content.length > 128 * 1024) {
    problems.push('Content is required and limited to 128 KiB.');
  }
  if (tags.length > 32 || tags.some((tag) => tag.length > 64)) {
    problems.push('At most 32 tags of 64 characters.');
  }
  if (featureIds.length > 32) {
    problems.push('At most 32 feature identifiers.');
  }
  if (
    !form.confidence.trim() ||
    !Number.isFinite(confidence) ||
    confidence < 0 ||
    confidence > 1
  ) {
    problems.push('Confidence must be between 0 and 1.');
  }

  const dirty = useMemo(
    () => JSON.stringify(form) !== JSON.stringify(initialForm),
    [form, initialForm],
  );

  useEffect(() => {
    if (!dirty) return;
    const onBeforeUnload = (event: BeforeUnloadEvent) => {
      event.preventDefault();
      event.returnValue = '';
    };
    window.addEventListener('beforeunload', onBeforeUnload);
    return () => window.removeEventListener('beforeunload', onBeforeUnload);
  }, [dirty]);

  const close = () => {
    if (mutation.isPending) return;
    if (dirty && !window.confirm('Discard this unsaved draft?')) return;
    onClose();
  };

  const update = <K extends keyof FormState>(key: K, value: FormState[K]) =>
    setForm((current) => ({ ...current, [key]: value }));

  const submit = () => {
    setAttempted(true);
    if (problems.length > 0 || mutation.isPending) {
      setPreview(false);
      return;
    }
    const draft: DraftInput = {
      title: form.title,
      summary: form.summary,
      content: form.content,
      knowledgeType: form.knowledgeType,
      importance: form.importance,
      confidence,
      tags,
      featureIds,
    };
    if (mode === 'create') {
      create.mutate(
        { projectId: form.projectId.trim() === '' ? null : form.projectId.trim(), draft },
        { onSuccess: onProposal },
      );
    } else if (initial) {
      edit.mutate({ expectedIntegrity: initial.integrity, draft }, { onSuccess: onProposal });
    }
  };

  return (
    <div
      className={styles.modalBackdrop}
      role="presentation"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget) close();
      }}
    >
      <div
        className={ui.editor}
        role="dialog"
        aria-modal="true"
        aria-labelledby="memory-form-title"
      >
        <div className={ui.heading}>
          <h3 id="memory-form-title" className={styles.modalTitle}>
            {mode === 'create' ? 'New memory' : 'Edit memory'}
          </h3>
          <Button variant="quiet" onClick={close}>
            Close
          </Button>
        </div>

        <div className={ui.body}>
          <label>
            Title
            <input
              autoFocus
              required
              name="title"
              className={styles.input}
              value={form.title}
              placeholder="Give this memory a short name"
              maxLength={200}
              onChange={(event) => update('title', event.target.value)}
            />
          </label>
          <div className={ui.pair}>
            <ProjectField
              value={form.projectId}
              onChange={(value) => update('projectId', value)}
              disabled={mode === 'edit'}
            />
            <label>
              Knowledge type
              <select
                name="knowledgeType"
                className={styles.select}
                value={form.knowledgeType}
                onChange={(e) => update('knowledgeType', e.target.value as KnowledgeType)}
              >
                {KNOWLEDGE_TYPES.map((type) => (
                  <option key={type} value={type}>
                    {readable(type)}
                  </option>
                ))}
              </select>
            </label>
          </div>
          <label>
            Summary
            <textarea
              required
              name="summary"
              className={styles.textarea}
              rows={2}
              placeholder="What should your assistant remember?"
              maxLength={2000}
              value={form.summary}
              onChange={(event) => update('summary', event.target.value)}
            />
          </label>
          <div>
            <div className={ui.line}>
              <label htmlFor="memory-content">
                Content{' '}
                <small>
                  {form.content
                    ? form.content.length.toLocaleString() + ' characters'
                    : 'Markdown supported'}
                </small>
              </label>
              <button
                type="button"
                className={ui.textButton}
                aria-pressed={preview}
                onClick={() => setPreview(!preview)}
              >
                {preview ? 'Write' : 'Show preview'}
              </button>
            </div>
            {preview ? (
              <div className={ui.preview} aria-label="Markdown preview">
                {form.content ? (
                  <MarkdownView markdown={form.content} />
                ) : (
                  'Write some content to preview it here.'
                )}
              </div>
            ) : (
              <textarea
                id="memory-content"
                required
                name="content"
                className={styles.textarea}
                rows={6}
                placeholder="Add the details, reasoning or steps worth keeping."
                value={form.content}
                onChange={(event) => update('content', event.target.value)}
              />
            )}
          </div>
          <label>
            Tags (optional)
            <input
              name="tags"
              className={styles.input}
              placeholder="Separate tags with commas"
              value={form.tags}
              onChange={(event) => update('tags', event.target.value)}
            />
          </label>
          <details className={ui.advanced}>
            <summary>Advanced settings</summary>
            <div className={ui.pair}>
              <label>
                Importance
                <select
                  name="importance"
                  className={styles.select}
                  value={form.importance}
                  onChange={(e) => update('importance', e.target.value as Importance)}
                >
                  {IMPORTANCE_LEVELS.map((level) => (
                    <option key={level} value={level}>
                      {readable(level)}
                    </option>
                  ))}
                </select>
              </label>
              <label>
                Confidence (0 to 1)
                <input
                  name="confidence"
                  type="number"
                  min={0}
                  max={1}
                  step={0.05}
                  className={styles.input}
                  value={form.confidence}
                  onChange={(e) => update('confidence', e.target.value)}
                />
              </label>
              <label>
                Feature IDs
                <input
                  name="featureIds"
                  className={styles.input}
                  placeholder="Separate IDs with commas"
                  value={form.featureIds}
                  onChange={(e) => update('featureIds', e.target.value)}
                />
              </label>
            </div>
          </details>
        </div>
        {attempted && problems.length > 0 && (
          <ul className={ui.errors} role="alert">
            {problems.map((problem) => (
              <li key={problem}>{problem}</li>
            ))}
          </ul>
        )}
        {mutation.isError && (
          <p className={styles.error} role="alert">
            {describePersonalError(mutation.error)}
          </p>
        )}
        <div className={ui.footer}>
          <small>You’ll review this draft before publishing.</small>
          <Button variant="quiet" onClick={close}>
            Cancel
          </Button>
          <button
            type="button"
            className={ui.primary}
            disabled={mutation.isPending}
            onClick={submit}
          >
            {mutation.isPending
              ? 'Preparing…'
              : mode === 'create'
                ? 'Prepare creation'
                : 'Prepare edit'}
          </button>
        </div>
      </div>
    </div>
  );
}
