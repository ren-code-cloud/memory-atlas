import { useState, type FormEvent } from 'react';
import { Button } from '@/components/atoms/Button/Button';
import { describePersonalError, PersonalApiError } from './api';
import {
  useIndexQuery,
  useRebuildIndex,
  useSearchQuery,
} from './queries';
import { RequireRepository } from './RequireRepository';
import {
  IMPORTANCE_LEVELS,
  KNOWLEDGE_TYPES,
  type SearchMode,
  type SearchRequest,
  type SearchSource,
} from './types';

const SOURCE_LABELS: Record<SearchSource, string> = {
  keyword: 'Keyword',
  semantic: 'Semantic',
  both: 'Both',
};
import styles from './personal.module.css';

export function SearchView() {
  return (
    <RequireRepository>
      <SearchBody />
    </RequireRepository>
  );
}

/**
 * The semantic-unavailable notice is reserved for the sanitized 503
 * class, never for auth, invalid, denied or internal failures.
 */
export function isSemanticUnavailableError(error: unknown): boolean {
  return (
    error instanceof PersonalApiError &&
    error.status === 503 &&
    error.code === 'temporarily_unavailable'
  );
}

const SEMANTIC_UNAVAILABLE_REASON = 'Semantic unavailable: no embedding worker configured';

function splitList(value: string): string[] {
  return value
    .split(',')
    .map((entry) => entry.trim())
    .filter((entry) => entry.length > 0);
}

function escapeRegExp(value: string): string {
  return value.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}

/** Highlights literal query terms in a verified snippet. */
function Highlighted({ text, terms }: { text: string; terms: string[] }) {
  const usable = terms.filter((term) => term.length > 0);
  if (usable.length === 0) return <>{text}</>;
  const pattern = new RegExp(`(${usable.map(escapeRegExp).join('|')})`, 'gi');
  return (
    <>
      {text.split(pattern).map((part, index) =>
        usable.some((term) => part.toLowerCase() === term.toLowerCase()) ? (
          <mark key={index}>{part}</mark>
        ) : (
          <span key={index}>{part}</span>
        ),
      )}
    </>
  );
}

function SearchBody() {
  const [text, setText] = useState('');
  const [projectId, setProjectId] = useState('');
  const [knowledgeType, setKnowledgeType] = useState('');
  const [importance, setImportance] = useState('');
  const [tags, setTags] = useState('');
  const [limit, setLimit] = useState(20);
  const [mode, setMode] = useState<SearchMode>('keyword');
  const [submitted, setSubmitted] = useState<SearchRequest | null>(null);
  const search = useSearchQuery(submitted ?? { query: '' }, submitted !== null);
  const index = useIndexQuery(true);
  const rebuild = useRebuildIndex();

  const submit = (event: FormEvent) => {
    event.preventDefault();
    const query = text.trim();
    if (query.length === 0) return;
    setSubmitted({
      query,
      mode,
      limit,
      projectId: projectId.trim() || null,
      knowledgeType: knowledgeType || null,
      importance: importance || null,
      tags: splitList(tags),
    });
  };

  const terms = submitted?.query.split(/\s+/).filter(Boolean) ?? [];
  const results = search.data?.results ?? [];
  const semanticOptionsDisabled = index.data?.semanticAvailable === false;
  const semanticUnavailable =
    submitted !== null &&
    submitted.mode !== undefined &&
    submitted.mode !== 'keyword' &&
    search.isError &&
    isSemanticUnavailableError(search.error);
  const retryAsKeyword = () => {
    if (submitted === null) return;
    setMode('keyword');
    setSubmitted({ ...submitted, mode: 'keyword' });
  };

  return (
    <div className={styles.view}>
      <section className={styles.panel} aria-labelledby="search-index">
        <div className={styles.panelHeader}>
          <h2 id="search-index" className={styles.panelTitle}>
            Keyword index
          </h2>
          <span
            data-testid="index-status"
            className={`${styles.pill} ${
              index.data?.installed && index.data.integrity
                ? styles.pillReady
                : styles.pillWarn
            }`}
          >
            {index.isLoading
              ? 'checking'
              : index.data?.recovering || index.data?.readiness === 'recovering'
                ? 'recovering'
                : index.data?.installed
                  ? index.data.integrity
                    ? 'healthy'
                    : 'inconsistent'
                  : 'not initialized'}
          </span>
        </div>
        {index.isError && (
          <p className={styles.error} role="alert">
            {describePersonalError(index.error)}
          </p>
        )}
        {index.data && (
          <p className={styles.muted}>
            {index.data.indexed} of {index.data.documents} indexed, format{' '}
            {index.data.formatVersion ?? 'none'}, {index.data.stale} stale,{' '}
            {index.data.invalid} unverifiable
            {index.data.readiness ? `, readiness ${index.data.readiness}` : ''}.
          </p>
        )}
        {index.data?.vectorJobs && (
          <p className={styles.muted}>
            Vector jobs: {index.data.vectorJobs.pending} pending,{' '}
            {index.data.vectorJobs.running} running, {index.data.vectorJobs.succeeded}{' '}
            succeeded, {index.data.vectorJobs.failed_retryable} retryable failures,{' '}
            {index.data.vectorJobs.dead_letter} dead-letter,{' '}
            {index.data.vectorJobs.superseded} superseded,{' '}
            {index.data.vectorJobs.purged} purged.
          </p>
        )}
        {(!index.data?.installed || !index.data?.integrity) && (
          <p className={styles.notice}>
            Search needs a healthy derived index. Rebuilding reads verified canonical
            Markdown and never changes it.
          </p>
        )}
        <div className={styles.actions}>
          <Button
            variant="solid"
            disabled={rebuild.isPending}
            onClick={() => rebuild.mutate()}
          >
            {rebuild.isPending ? 'Rebuilding…' : 'Rebuild index'}
          </Button>
          <Button variant="quiet" onClick={() => void index.refetch()}>
            Recheck
          </Button>
        </div>
        {rebuild.isError && (
          <p className={styles.error} role="alert">
            {describePersonalError(rebuild.error)}
          </p>
        )}
      </section>

      <form className={styles.panel} onSubmit={submit} aria-label="Search memories">
        <div className={styles.formGrid}>
          <label className={styles.field}>
            <span className={styles.fieldLabel}>Query</span>
            <input
              name="query"
              className={styles.input}
              value={text}
              onChange={(event) => setText(event.target.value)}
              placeholder="words to find"
              autoFocus
            />
          </label>
          <label className={styles.field}>
            <span className={styles.fieldLabel}>Mode</span>
            <select
              name="mode"
              className={styles.select}
              value={mode}
              aria-describedby={
                semanticOptionsDisabled ? 'search-semantic-unavailable-reason' : undefined
              }
              onChange={(event) => setMode(event.target.value as SearchMode)}
            >
              <option value="keyword">Keyword</option>
              <option
                value="semantic"
                disabled={semanticOptionsDisabled}
                title={semanticOptionsDisabled ? SEMANTIC_UNAVAILABLE_REASON : undefined}
              >
                Semantic
              </option>
              <option
                value="hybrid"
                disabled={semanticOptionsDisabled}
                title={semanticOptionsDisabled ? SEMANTIC_UNAVAILABLE_REASON : undefined}
              >
                Hybrid
              </option>
            </select>
            {semanticOptionsDisabled && (
              <span id="search-semantic-unavailable-reason" className={styles.muted}>
                {SEMANTIC_UNAVAILABLE_REASON}
              </span>
            )}
          </label>
          <label className={styles.field}>
            <span className={styles.fieldLabel}>Project</span>
            <input
              name="projectId"
              className={styles.input}
              value={projectId}
              onChange={(event) => setProjectId(event.target.value)}
              placeholder="any"
            />
          </label>
          <label className={styles.field}>
            <span className={styles.fieldLabel}>Knowledge type</span>
            <select
              name="knowledgeType"
              className={styles.select}
              value={knowledgeType}
              onChange={(event) => setKnowledgeType(event.target.value)}
            >
              <option value="">any</option>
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
              value={importance}
              onChange={(event) => setImportance(event.target.value)}
            >
              <option value="">any</option>
              {IMPORTANCE_LEVELS.map((level) => (
                <option key={level} value={level}>
                  {level}
                </option>
              ))}
            </select>
          </label>
          <label className={styles.field}>
            <span className={styles.fieldLabel}>Tags (comma separated)</span>
            <input
              name="tags"
              className={styles.input}
              value={tags}
              onChange={(event) => setTags(event.target.value)}
            />
          </label>
          <label className={styles.field}>
            <span className={styles.fieldLabel}>Results</span>
            <select
              name="limit"
              className={styles.select}
              value={limit}
              onChange={(event) => setLimit(Number(event.target.value))}
            >
              {[10, 20, 50, 100].map((value) => (
                <option key={value} value={value}>
                  {value}
                </option>
              ))}
            </select>
          </label>
        </div>
        <div className={styles.actions}>
          <Button type="submit" variant="solid" disabled={text.trim().length === 0}>
            Search
          </Button>
          {submitted && (
            <Button
              variant="quiet"
              onClick={() => {
                setSubmitted(null);
                setText('');
              }}
            >
              Clear
            </Button>
          )}
        </div>
      </form>

      <section className={styles.panel} aria-labelledby="search-results" aria-live="polite">
        <div className={styles.panelHeader}>
          <h2 id="search-results" className={styles.panelTitle}>
            Results
          </h2>
          {submitted && <span className={styles.pill}>{results.length} shown</span>}
        </div>
        {!submitted && <p className={styles.empty}>Enter a query to search your memories.</p>}
        {search.isFetching && (
          <p className={styles.muted} role="status">
            Searching…
          </p>
        )}
        {search.isError && semanticUnavailable && (
          <div className={styles.notice} role="alert">
            <p>
              Semantic search is unavailable right now. Your memories are safe; keyword
              search still works.
            </p>
            <div className={styles.actions}>
              <Button variant="solid" onClick={retryAsKeyword}>
                Retry as keyword
              </Button>
            </div>
          </div>
        )}
        {search.isError && !semanticUnavailable && (
          <p className={styles.error} role="alert">
            {describePersonalError(search.error)}
          </p>
        )}
        {search.data?.degraded && (
          <p className={styles.notice} role="status">
            {search.data.mode === 'semantic'
              ? 'Keyword search is unavailable, so these are semantic results.'
              : 'Semantic search is unavailable, so these are keyword results.'}
          </p>
        )}
        {submitted && !search.isFetching && !search.isError && results.length === 0 && (
          <p className={styles.empty}>
            No memories matched. Try fewer terms, another filter, or rebuild the index if
            it is not healthy.
          </p>
        )}
        {results.length > 0 && (
          <ul className={styles.list}>
            {results.map((result) => (
              <li key={result.memory.id}>
                <div className={styles.listItem}>
                  <span className={styles.itemTitle}>
                    <span>{result.memory.title}</span>
                    <span className={styles.tag}>{result.memory.knowledgeType}</span>
                    <span className={styles.tag}>
                      {SOURCE_LABELS[result.source ?? 'keyword']}
                    </span>
                  </span>
                  <span className={styles.itemMeta}>
                    <span>{new Date(result.memory.createdAt).toLocaleString()}</span>
                    {result.memory.projectId && (
                      <span>project {result.memory.projectId}</span>
                    )}
                    <span>{result.memory.importance}</span>
                    <span>rev {result.memory.revision}</span>
                  </span>
                  <span className={styles.snippet}>
                    <Highlighted text={result.snippet} terms={terms} />
                  </span>
                </div>
              </li>
            ))}
          </ul>
        )}
      </section>
    </div>
  );
}
