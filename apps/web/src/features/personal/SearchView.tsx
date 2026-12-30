import { SearchIcon } from '@/components/icons/icons';
import ui from './Compose.module.css';
import { ProjectField, readable } from './ProjectField';
import { useState, type FormEvent } from 'react';
import { Button } from '@/components/atoms/Button/Button';
import { describePersonalError, PersonalApiError } from './api';
import { useIndexQuery, useMemoriesQuery, useRebuildIndex, useSearchQuery } from './queries';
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

export function SearchView({ initialQuery = '' }: { initialQuery?: string }) {
  return (
    <RequireRepository>
      <SearchBody initialQuery={initialQuery} />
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
      {text
        .split(pattern)
        .map((part, index) =>
          usable.some((term) => part.toLowerCase() === term.toLowerCase()) ? (
            <mark key={index}>{part}</mark>
          ) : (
            <span key={index}>{part}</span>
          ),
        )}
    </>
  );
}

function SearchBody({ initialQuery }: { initialQuery: string }) {
  const [text, setText] = useState(initialQuery);
  const [projectId, setProjectId] = useState('');
  const [knowledgeType, setKnowledgeType] = useState('');
  const [importance, setImportance] = useState('');
  const [tags, setTags] = useState('');
  const [limit, setLimit] = useState(20);
  const [mode, setMode] = useState<SearchMode>('keyword');
  const [submitted, setSubmitted] = useState<SearchRequest | null>(() =>
    initialQuery ? { query: initialQuery, mode, limit } : null,
  );

  const search = useSearchQuery(submitted ?? { query: '' }, submitted !== null);
  const index = useIndexQuery(true);
  const rebuild = useRebuildIndex();
  const [indexOpen, setIndexOpen] = useState(false);
  const jobs = index.data?.vectorJobs;
  const needsAttention =
    index.isError ||
    (index.data &&
      (!index.data.installed ||
        !index.data.integrity ||
        index.data.recovering ||
        index.data.readiness === 'recovering' ||
        jobs?.dead_letter ||
        jobs?.failed_retryable));
  const indexRequired = Boolean(needsAttention || rebuild.isPending || rebuild.isError);
  const showIndex = indexRequired || indexOpen;
  const filterCount = [knowledgeType, importance, tags.trim(), limit !== 20].filter(
    Boolean,
  ).length;

  const showRecent = !submitted && !projectId && filterCount === 0;
  const recent = useMemoriesQuery({ limit: 5 }, showRecent);

  const submit = (event: FormEvent) => {
    event.preventDefault();
    const query = text.trim();
    if (!query || (semanticOptionsDisabled && mode !== 'keyword')) return;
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
    <div className={ui.search}>
      <form onSubmit={submit} aria-label="Search memories">
        <div className={ui.query}>
          <label>
            <SearchIcon size={21} />
            <input
              name="query"
              type="search"
              aria-label="Query"
              autoFocus
              value={text}
              placeholder="Search your memories…"
              onChange={(e) => setText(e.target.value)}
            />
          </label>
          <button
            type="submit"
            className={ui.primary}
            disabled={!text.trim() || (mode !== 'keyword' && semanticOptionsDisabled)}
          >
            Search
          </button>
        </div>
        <div className={ui.tools}>
          <fieldset className={ui.modes}>
            <legend className="visually-hidden">Search mode</legend>
            {(['keyword', 'semantic', 'hybrid'] as const).map((value) => (
              <label key={value}>
                <input
                  type="radio"
                  name="mode"
                  checked={mode === value}
                  value={value}
                  disabled={value !== 'keyword' && semanticOptionsDisabled}
                  onChange={() => setMode(value)}
                />
                <span>{readable(value)}</span>
              </label>
            ))}
          </fieldset>
          <ProjectField search value={projectId} onChange={setProjectId} />
        </div>
        <p className={ui.hint}>
          {mode === 'keyword'
            ? 'Find matching words or phrases.'
            : mode === 'semantic'
              ? 'Find related ideas, even when the wording differs.'
              : 'Match both wording and meaning.'}
        </p>
        {semanticOptionsDisabled && (
          <p className={ui.hint} role="status">
            {SEMANTIC_UNAVAILABLE_REASON}
          </p>
        )}
        <details className={styles.filters}>
          <summary>More filters{filterCount > 0 ? ` (${filterCount})` : ''}</summary>
          <div className={styles.formGrid}>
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
                    {readable(type)}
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
                    {readable(level)}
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
        </details>
        {(submitted || filterCount > 0 || projectId) && (
          <button
            type="button"
            className={ui.textButton}
            onClick={() => {
              setText('');
              setProjectId('');
              setSubmitted(null);
              setTags('');
              setKnowledgeType('');
              setImportance('');
              setLimit(20);
            }}
          >
            Clear
          </button>
        )}
      </form>
      {showRecent && !!recent.data?.items.length && (
        <section className={ui.recent}>
          <h2>Recent memories</h2>
          {recent.data.items.map((memory) => (
            <a key={memory.id} href={'#/memories/' + encodeURIComponent(memory.id)}>
              <span>{memory.title}</span>
              <small>
                {memory.projectId ?? 'Workspace'} · {readable(memory.knowledgeType)}
              </small>
              <span aria-hidden="true">→</span>
            </a>
          ))}
        </section>
      )}
      {submitted && (
        <section
          className={styles.collection}
          aria-labelledby="search-results"
          aria-live="polite"
        >
          <div className={styles.panelHeader}>
            <h2 id="search-results" className={styles.panelTitle}>
              Results
            </h2>
            {search.data && !search.isFetching && !search.isError && (
              <span className={styles.pill}>{results.length} shown</span>
            )}
          </div>
          <p className={ui.context}>
            “{submitted.query}” ·{' '}
            {search.data?.mode
              ? readable(search.data.mode)
              : 'Requested ' + readable(submitted.mode ?? 'keyword')}
            {submitted.projectId && ' · ' + submitted.projectId}
          </p>
          {search.isFetching && (
            <p className={styles.muted} role="status">
              Searching…
            </p>
          )}
          {search.isError && semanticUnavailable && (
            <div className={styles.notice} role="alert">
              <p>
                Semantic search is unavailable right now. Your memories are safe; keyword search
                still works.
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
            <p className={styles.empty}>No matches. Try fewer words or change the filters.</p>
          )}
          {results.length > 0 && (
            <ul className={styles.list}>
              {results.map((result) => (
                <li key={result.memory.id}>
                  <div className={styles.listItem}>
                    <span className={styles.itemTitle}>
                      <a href={'#/memories/' + encodeURIComponent(result.memory.id)}>
                        {result.memory.title}
                      </a>
                      <span className={styles.tag}>
                        {readable(result.memory.knowledgeType)}
                      </span>
                      <span className={styles.tag}>
                        {result.source ? SOURCE_LABELS[result.source] : 'Source unavailable'}
                      </span>
                    </span>
                    <span className={styles.itemMeta}>
                      <span>
                        {new Date(result.memory.createdAt).toLocaleDateString(undefined, {
                          dateStyle: 'medium',
                        })}
                      </span>
                      {result.memory.projectId && <span>{result.memory.projectId}</span>}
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
      )}
      <section className={styles.indexPanel} aria-labelledby="search-index">
        <div className={styles.panelHeader}>
          <h2 id="search-index" className={styles.panelTitle}>
            Keyword index
          </h2>
          <span
            data-testid="index-status"
            className={`${styles.pill} ${
              index.data?.installed && index.data.integrity ? styles.pillReady : styles.pillWarn
            }`}
          >
            {index.isError
              ? 'unavailable'
              : index.isLoading
                ? 'checking'
                : index.data?.recovering || index.data?.readiness === 'recovering'
                  ? 'recovering'
                  : index.data?.installed
                    ? index.data.integrity
                      ? 'healthy'
                      : 'inconsistent'
                    : 'not initialized'}
          </span>
          {!indexRequired && (
            <Button
              variant="quiet"
              aria-expanded={showIndex}
              aria-controls="index-details"
              onClick={() => setIndexOpen(!showIndex)}
            >
              {showIndex ? 'Hide details' : 'Details'}
            </Button>
          )}
        </div>
        <div id="index-details" className={styles.indexDetails} hidden={!showIndex}>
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
              {index.data.vectorJobs.superseded} superseded, {index.data.vectorJobs.purged}{' '}
              purged.
            </p>
          )}
          {index.data && (!index.data.installed || !index.data.integrity) && (
            <p className={styles.notice}>
              Rebuilding the index leaves your Markdown files unchanged.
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
        </div>
      </section>
    </div>
  );
}
