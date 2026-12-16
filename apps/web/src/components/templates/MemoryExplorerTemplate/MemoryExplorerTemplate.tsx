import type { ReactNode } from 'react';
import styles from './MemoryExplorerTemplate.module.css';

interface MemoryExplorerTemplateProps {
  header: ReactNode;
  search: ReactNode;
  brain: ReactNode;
  timeline: ReactNode;
  details: ReactNode;
  hint: ReactNode;
  /** Atlas type legend (real counts only). */
  legend?: ReactNode;
  /** Reset / Fit / Focus rail for the 3D canvas. */
  controls?: ReactNode;
}

/**
 * Full-bleed brain stage with floating overlay slots. The canvas owns the
 * hero space; every panel is a quiet glass layer above it.
 */
export function MemoryExplorerTemplate({
  header,
  search,
  brain,
  timeline,
  details,
  hint,
  legend,
  controls,
}: MemoryExplorerTemplateProps) {
  return (
    <div className={`atmosphere ${styles.page}`}>
      {header}
      <main className={styles.stage}>
        <div className={styles.brainLayer} aria-hidden="true">
          {brain}
        </div>

        <div className={styles.searchSlot}>{search}</div>

        {legend && <div className={styles.legendSlot}>{legend}</div>}

        {controls && (
          <div className={styles.controlsSlot} aria-hidden="false">
            {controls}
          </div>
        )}

        <div className={styles.timelineSlot}>{timeline}</div>

        {details}

        <div className={styles.hintSlot}>{hint}</div>
      </main>
    </div>
  );
}
