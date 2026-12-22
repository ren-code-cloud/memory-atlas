import { useId, useState } from 'react';
import { shortenIdentifier } from './navigation';
import styles from './views.module.css';

/**
 * One long identifier. It is truncated visually and can be deliberately
 * revealed by keyboard or pointer. The full value is never in the accessible
 * name of a collapsed control.
 */
export function IdentifierField({ value, label }: { value: string; label: string }) {
  const [expanded, setExpanded] = useState(false);
  const id = useId();
  const truncated = shortenIdentifier(value) !== value;

  return (
    <span className={styles.identifier}>
      <code id={id} className={styles.identifierValue}>
        {expanded ? value : shortenIdentifier(value)}
      </code>
      {truncated && (
        <button
          type="button"
          className={styles.identifierToggle}
          aria-expanded={expanded}
          aria-controls={id}
          onClick={() => setExpanded((current) => !current)}
        >
          {expanded ? `Hide full ${label}` : `Show full ${label}`}
        </button>
      )}
    </span>
  );
}
