import type { KeyboardEvent, RefObject } from "react";
import { CloseIcon, SearchIcon } from "@/components/icons/icons";
import styles from "./SearchInput.module.css";

interface SearchInputProps {
  value: string;
  onChange: (value: string) => void;
  onClear: () => void;
  onKeyDown?: (event: KeyboardEvent<HTMLInputElement>) => void;
  onFocus?: () => void;
  onBlur?: () => void;
  inputRef?: RefObject<HTMLInputElement>;
  showHint?: boolean;
  expanded?: boolean;
}

export function SearchInput({
  value,
  onChange,
  onClear,
  onKeyDown,
  onFocus,
  onBlur,
  inputRef,
  showHint = true,
  expanded = false,
}: SearchInputProps) {
  const platformHint = navigator.platform.toLowerCase().includes("mac")
    ? "⌘K"
    : "Ctrl K";

  return (
    <div className={`${styles.wrapper} ${expanded ? styles.expanded : ""}`}>
      <SearchIcon size={18} className={styles.icon} />
      <input
        ref={inputRef}
        type="search"
        role="combobox"
        aria-expanded={expanded}
        aria-controls="memory-search-results"
        aria-label="Search your memories"
        className={styles.input}
        placeholder="Search your memories…"
        value={value}
        onChange={(event) => onChange(event.target.value)}
        onKeyDown={onKeyDown}
        onFocus={onFocus}
        onBlur={onBlur}
        autoComplete="off"
        spellCheck={false}
      />
      {value ? (
        <button
          type="button"
          className={styles.clear}
          onClick={onClear}
          aria-label="Clear search"
        >
          <CloseIcon size={14} />
        </button>
      ) : showHint ? (
        <kbd className={styles.hint} aria-hidden="true">
          {platformHint}
        </kbd>
      ) : null}
    </div>
  );
}
