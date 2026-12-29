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
  /** Active-filter chips, rendered below the search slot. */
  filters?: ReactNode;
}

/**
 * Full-bleed brain stage with floating overlay slots. The canvas owns the
 * hero space; every panel is a quiet glass layer above it. The page fills
 * its container (height:100%); the shell owns the viewport lock above it.
 * brain, legend and controls share one positioned body so the overlays stay
 * inside the canvas bounds at every size.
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
  filters,
}: MemoryExplorerTemplateProps) {
  return (
    <div className={`atmosphere ${styles.page}`}>
      {header}
      <main className={styles.stage}>
        <div className={styles.stageBody}>
          <div className={styles.brainLayer} aria-hidden="true">
            {brain}
          </div>

          {legend && <div className={styles.legendSlot}>{legend}</div>}

          {controls && (
            <div className={styles.controlsSlot} aria-hidden="false">
              {controls}
            </div>
          )}
        </div>

        <div className={styles.searchSlot}>{search}</div>

        {filters && <div className={styles.filtersSlot}>{filters}</div>}

        {timeline && <div className={styles.timelineSlot}>{timeline}</div>}

        {details && <div className={styles.detailsSlot}>{details}</div>}

        <div className={styles.hintSlot}>{hint}</div>
      </main>
    </div>
  );
}
