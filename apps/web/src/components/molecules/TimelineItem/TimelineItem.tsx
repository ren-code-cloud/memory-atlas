import { forwardRef } from 'react';
import type { Memory } from '@/features/memory/model/types';
import { MEMORY_TYPE_META } from '@/features/memory/model/types';
import { formatTimelineDate } from '@/lib/formatDate';
import styles from './TimelineItem.module.css';

interface TimelineItemProps {
  memory: Memory;
  selected: boolean;
  onSelect: (id: string) => void;
}

export const TimelineItem = forwardRef<HTMLButtonElement, TimelineItemProps>(
  ({ memory, selected, onSelect }, ref) => {
    const { day, month } = formatTimelineDate(memory.date);

    return (
      <li>
        <button
          ref={ref}
          type="button"
          className={`${styles.item} ${selected ? styles.selected : ''}`}
          aria-pressed={selected}
          onClick={() => onSelect(memory.id)}
        >
          <span className={styles.date} aria-hidden="true">
            <span className={styles.day}>{day}</span>
            <span className={styles.month}>{month}</span>
          </span>
          <span className={styles.body}>
            <span className={styles.title}>{memory.title}</span>
            <span className={styles.meta}>{MEMORY_TYPE_META[memory.type].label}</span>
          </span>
        </button>
      </li>
    );
  },
);

TimelineItem.displayName = 'TimelineItem';
