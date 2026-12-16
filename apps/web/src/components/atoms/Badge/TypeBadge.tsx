import { MEMORY_TYPE_META, type MemoryType } from '@/features/memory/model/types';
import styles from './Badge.module.css';

interface BadgeProps {
  type: MemoryType;
  active?: boolean;
}

export function TypeBadge({ type, active = false }: BadgeProps) {
  return (
    <span className={`${styles.badge} ${active ? styles.active : ''}`}>
      <span className={styles.dot} aria-hidden="true" />
      {MEMORY_TYPE_META[type].label}
    </span>
  );
}
