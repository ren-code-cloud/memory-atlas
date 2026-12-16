import { useCallback, useEffect, useRef, useState } from "react";
import type { KeyboardEvent, RefObject } from "react";
import { TypeBadge } from "@/components/atoms/Badge/TypeBadge";
import { SearchInput } from "@/components/molecules/SearchInput/SearchInput";
import type { MemorySearchResult } from "@/features/memory/model/graph";
import { formatMemoryDate } from "@/lib/formatDate";
import styles from "./SearchExperience.module.css";

interface SearchExperienceProps {
  query: string;
  onQueryChange: (value: string) => void;
  results: MemorySearchResult[];
  isSearching: boolean;
  /** True when the last search request failed. */
  isError?: boolean;
  /** Re-runs the current query. */
  onRetry?: () => void;
  hasQuery: boolean;
  inputRef: RefObject<HTMLInputElement>;
  onSelectMemory: (id: string) => void;
  /** Real memory titles offered as starting points (never fabricated). */
  suggestions?: string[];
}

export function SearchExperience({
  query,
  onQueryChange,
  results,
  isSearching,
  isError = false,
  onRetry,
  hasQuery,
  inputRef,
  onSelectMemory,
  suggestions = [],
}: SearchExperienceProps) {
  const [open, setOpen] = useState(false);
  const [activeIndex, setActiveIndex] = useState(-1);
  const containerRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    setActiveIndex(-1);
  }, [query, results]);

  const close = useCallback(() => setOpen(false), []);

  const handleFocus = useCallback(() => setOpen(true), []);

  const handleBlur = useCallback((event: React.FocusEvent<HTMLDivElement>) => {
    if (!containerRef.current?.contains(event.relatedTarget as Node)) {
      setOpen(false);
    }
  }, []);

  const selectResult = useCallback(
    (result: MemorySearchResult) => {
      onSelectMemory(result.memory.id);
      close();
      inputRef.current?.blur();
    },
    [onSelectMemory, close],
  );

  const handleKeyDown = useCallback(
    (event: KeyboardEvent<HTMLInputElement>) => {
      if (event.key === "Escape") {
        if (open) {
          event.preventDefault();
          close();
        }
        return;
      }
      if (!open) return;

      if (event.key === "ArrowDown") {
        event.preventDefault();
        setActiveIndex((index) => Math.min(index + 1, results.length - 1));
      } else if (event.key === "ArrowUp") {
        event.preventDefault();
        setActiveIndex((index) => Math.max(index - 1, 0));
      } else if (event.key === "Enter") {
        const hit = results[activeIndex];
        if (hit) {
          event.preventDefault();
          selectResult(hit);
        }
      }
    },
    [open, results, activeIndex, close, selectResult],
  );

  return (
    <div
      ref={containerRef}
      className={`${styles.experience} ${open ? styles.expanded : ""}`}
      onBlur={handleBlur}
    >
      <div className={styles.searchArea}>
        <SearchInput
          value={query}
          onChange={onQueryChange}
          onClear={() => {
            onQueryChange("");
            inputRef.current?.focus();
          }}
          onKeyDown={handleKeyDown}
          onFocus={handleFocus}
          inputRef={inputRef}
          showHint={!hasQuery}
          expanded={open}
        />

        {open && (
          <div
            id="memory-search-results"
            role="listbox"
            aria-label="Search results"
            className={styles.results}
          >
            {hasQuery ? (
              isSearching ? (
                <LoadingState />
              ) : isError ? (
                <ErrorState onRetry={onRetry} />
              ) : results.length > 0 ? (
                <ul className={styles.list}>
                  {results.map((result, index) => (
                    <li key={result.memory.id}>
                      <button
                        type="button"
                        role="option"
                        aria-selected={index === activeIndex}
                        className={`${styles.result} ${index === activeIndex ? styles.resultActive : ""}`}
                        onMouseDown={(event) => event.preventDefault()}
                        onClick={() => selectResult(result)}
                        onMouseEnter={() => setActiveIndex(index)}
                      >
                        <span className={styles.resultBody}>
                          <span className={styles.resultTitle}>
                            {result.memory.title}
                          </span>
                          <span className={styles.resultSummary}>
                            {result.memory.summary}
                          </span>
                        </span>
                        <span className={styles.resultMeta}>
                          {(result.duplicateResultsCollapsed ?? 0) > 0 && (
                            <span
                              className={styles.mergedBadge}
                              title="Identical duplicate captures merged into this result"
                            >
                              +{result.duplicateResultsCollapsed}
                            </span>
                          )}
                          <TypeBadge type={result.memory.type} />
                          <time
                            dateTime={result.memory.date}
                            className={styles.resultDate}
                          >
                            {formatMemoryDate(result.memory.date)}
                          </time>
                        </span>
                      </button>
                    </li>
                  ))}
                </ul>
              ) : (
                <EmptyState query={query} />
              )
            ) : suggestions.length > 0 ? (
              <div className={styles.examples}>
                <p className={styles.examplesLabel}>From your memories</p>
                <ul className={styles.examplesList}>
                  {suggestions.map((example) => (
                    <li key={example}>
                      <button
                        type="button"
                        className={styles.exampleChip}
                        onMouseDown={(event) => event.preventDefault()}
                        onClick={() => {
                          onQueryChange(example);
                          inputRef.current?.focus();
                        }}
                      >
                        {example}
                      </button>
                    </li>
                  ))}
                </ul>
              </div>
            ) : null}
          </div>
        )}
      </div>
    </div>
  );
}

function LoadingState() {
  return (
    <div
      className={styles.loading}
      aria-live="polite"
      aria-label="Searching memories"
    >
      {[0, 1, 2].map((row) => (
        <div key={row} className={styles.skeletonRow}>
          <div className={`${styles.skeletonLine} ${styles.skeletonTitle}`} />
          <div
            className={styles.skeletonLine}
            style={{ width: `${72 - row * 12}%` }}
          />
        </div>
      ))}
    </div>
  );
}

function EmptyState({ query }: { query: string }) {
  return (
    <div className={styles.empty}>
      <p className={styles.emptyTitle}>No relevant memories found.</p>
      <p className={styles.emptyHint}>
        Nothing matched “{query.trim()}”. Try a project name, a technology, or
        a phrase you remember discussing.
      </p>
    </div>
  );
}

function ErrorState({ onRetry }: { onRetry?: () => void }) {
  return (
    <div className={styles.error} role="alert">
      <p className={styles.emptyTitle}>Search could not complete.</p>
      <p className={styles.emptyHint}>
        The search service did not respond. Your memories are unaffected.
      </p>
      {onRetry && (
        <button
          type="button"
          className={styles.retryButton}
          onMouseDown={(event) => event.preventDefault()}
          onClick={onRetry}
        >
          Retry search
        </button>
      )}
    </div>
  );
}
