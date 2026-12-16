import { forwardRef } from 'react';
import { TimelineItem } from '@/components/molecules/TimelineItem/TimelineItem';
import type { Memory } from '@/features/memory/model/types';
import styles from './ActivityTimeline.module.css';

interface ActivityTimelineProps {
  entries: Memory[];
  selectedId: string | null;
  onSelect: (id: string) => void;
  orientation?: 'vertical' | 'horizontal';
}

export const ActivityTimeline = forwardRef<HTMLUListElement, ActivityTimelineProps>(
  ({ entries, selectedId, onSelect, orientation = 'vertical' }, ref) => {
    const horizontal = orientation === 'horizontal';
    return (
      <section
        className={`${styles.timeline} ${horizontal ? styles.horizontal : ''}`}
        aria-label="Recent activity"
      >
        <div className={styles.heading}>
          <h2 className={styles.title}>Recent</h2>
          <span className={styles.count}>{entries.length} memories</span>
        </div>

        {entries.length === 0 ? (
          <ul ref={ref} className={styles.list}>
            {[0, 1, 2, 3].map((row) => (
              <li key={row} className={styles.skeletonItem}>
                <span className={styles.skeletonDate} />
                <span className={styles.skeletonLine} />
              </li>
            ))}
          </ul>
        ) : (
          <ul ref={ref} className={styles.list} tabIndex={-1}>
            {entries.map((memory) => (
              <TimelineItem
                key={memory.id}
                memory={memory}
                selected={memory.id === selectedId}
                onSelect={onSelect}
              />
            ))}
          </ul>
        )}
      </section>
    );
  },
);

ActivityTimeline.displayName = 'ActivityTimeline';
