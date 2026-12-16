import { FocusIcon, FitIcon, RotateIcon } from '@/components/icons/icons';
import { dispatchCameraAction } from '@/components/organisms/BrainVisualization/cameraBus';
import styles from './BrainControls.module.css';

interface BrainControlsProps {
  /** A selection exists — the focus action has a target. */
  hasSelection: boolean;
}

/**
 * Vertical view-control rail for the atlas canvas. Presentational only:
 * actions are broadcast through the camera bus and executed by the
 * in-canvas CameraDirector (Reset returns to the canonical overview,
 * Fit frames the real layout bounds, Focus moves to the selection).
 */
export function BrainControls({ hasSelection }: BrainControlsProps) {
  return (
    <div className={styles.rail} role="toolbar" aria-label="Atlas view controls">
      <button
        type="button"
        className={styles.control}
        title="Reset view"
        aria-label="Reset view"
        onClick={() => dispatchCameraAction('reset')}
      >
        <RotateIcon size={15} />
      </button>
      <button
        type="button"
        className={styles.control}
        title="Fit brain"
        aria-label="Fit brain"
        onClick={() => dispatchCameraAction('fit')}
      >
        <FitIcon size={15} />
      </button>
      <button
        type="button"
        className={`${styles.control} ${hasSelection ? '' : styles.disabled}`}
        title={hasSelection ? 'Focus selection' : 'Select a memory first'}
        aria-label="Focus selection"
        aria-disabled={!hasSelection}
        disabled={!hasSelection}
        onClick={() => dispatchCameraAction('focus')}
      >
        <FocusIcon size={15} />
      </button>
    </div>
  );
}
