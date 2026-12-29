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
  if (!Number.isFinite(confidence) || confidence < 0 || confidence > 1) {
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
    if (dirty && !window.confirm('Discard this unsaved draft?')) return;
    onClose();
  };

  const update = <K extends keyof FormState>(key: K, value: FormState[K]) =>
    setForm((current) => ({ ...current, [key]: value }));

  const submit = () => {
    if (problems.length > 0 || mutation.isPending) return;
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
      edit.mutate(
        { expectedIntegrity: initial.integrity, draft },
        { onSuccess: onProposal },
      );
    }
  };

  return (
    <div className={styles.modalBackdrop} role="presentation" onMouseDown={(event) => {
      if (event.target === event.currentTarget) close();
    }}>
      <div
        className={styles.modal}
        role="dialog"
        aria-modal="true"
        aria-labelledby="memory-form-title"
      >
        <div className={styles.modalHeader}>
          <h3 id="memory-form-title" className={styles.modalTitle}>
            {mode === 'create' ? 'New memory' : 'Edit memory'}
          </h3>
          <Button variant="quiet" onClick={close}>
            Close
          </Button>
        </div>
        <p className={styles.notice}>
          Preparing a proposal writes nothing. The exact change is reviewed and approved
          before publication.
        </p>
        <div className={styles.formGrid}>
          <label className={styles.field}>
            <span className={styles.fieldLabel}>Title</span>
            <input
              name="title"
              className={styles.input}
              value={form.title}
              maxLength={200}
              onChange={(event) => update('title', event.target.value)}
            />
          </label>
          <label className={styles.field}>
            <span className={styles.fieldLabel}>Project (optional)</span>
            <input
              name="projectId"
              className={styles.input}
              value={form.projectId}
              onChange={(event) => update('projectId', event.target.value)}
              placeholder="project id"
              disabled={mode === 'edit'}
            />
          </label>
          <label className={styles.field}>
            <span className={styles.fieldLabel}>Knowledge type</span>
            <select
              name="knowledgeType"
              className={styles.select}
              value={form.knowledgeType}
              onChange={(event) => update('knowledgeType', event.target.value as KnowledgeType)}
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
              name="importance"
              className={styles.select}
              value={form.importance}
              onChange={(event) => update('importance', event.target.value as Importance)}
            >
              {IMPORTANCE_LEVELS.map((level) => (
                <option key={level} value={level}>
                  {level}
                </option>
              ))}
            </select>
          </label>
          <label className={styles.field}>
            <span className={styles.fieldLabel}>Confidence (0 to 1)</span>
            <input
              name="confidence"
              className={styles.input}
              type="number"
              min={0}
              max={1}
              step={0.05}
              value={form.confidence}
              onChange={(event) => update('confidence', event.target.value)}
            />
          </label>
          <label className={styles.field}>
            <span className={styles.fieldLabel}>Tags (comma separated)</span>
            <input
              name="tags"
              className={styles.input}
              value={form.tags}
              onChange={(event) => update('tags', event.target.value)}
            />
          </label>
          <label className={styles.field}>
            <span className={styles.fieldLabel}>Feature ids (comma separated)</span>
            <input
              name="featureIds"
              className={styles.input}
              value={form.featureIds}
              onChange={(event) => update('featureIds', event.target.value)}
            />
          </label>
        </div>
        <label className={styles.field}>
          <span className={styles.fieldLabel}>Summary</span>
          <textarea
            name="summary"
            className={styles.textarea}
            style={{ minHeight: 72 }}
            value={form.summary}
            maxLength={2000}
            onChange={(event) => update('summary', event.target.value)}
          />
        </label>
        <label className={styles.field}>
          <span className={styles.fieldLabel}>Content (Markdown)</span>
          <textarea
            name="content"
            className={styles.textarea}
            value={form.content}
            onChange={(event) => update('content', event.target.value)}
          />
        </label>
        <div className={styles.row}>
          <Button variant="quiet" aria-pressed={preview} onClick={() => setPreview((value) => !value)}>
            {preview ? 'Hide preview' : 'Show preview'}
          </Button>
          <span className={styles.muted}>{form.content.length} characters</span>
        </div>
        {preview && (
          <div className={styles.markdown} aria-label="Markdown preview">
            <MarkdownView markdown={form.content} />
          </div>
        )}
        {problems.length > 0 && (
          <ul className={styles.error} role="alert">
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
        <div className={styles.modalFooter}>
          <Button variant="quiet" onClick={close}>
            Cancel
          </Button>
          <Button
            variant="solid"
            disabled={problems.length > 0 || mutation.isPending}
            onClick={submit}
          >
            {mutation.isPending
              ? 'Preparingâ€¦'
              : mode === 'create'
                ? 'Prepare creation'
                : 'Prepare edit'}
          </Button>
        </div>
      </div>
    </div>
  );
}
