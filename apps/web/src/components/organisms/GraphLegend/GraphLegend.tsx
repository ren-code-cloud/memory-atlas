import { MEMORY_TYPE_META, type MemoryType } from '@/features/memory/model/types';
import { useTheme } from '@/app/theme';
import { TYPE_TINT_HEX } from '@/components/organisms/BrainVisualization/vizTheme';
import styles from './GraphLegend.module.css';

export interface LegendEntry {
  type: MemoryType;
  count: number;
}

interface GraphLegendProps {
  entries: LegendEntry[];
  totalMemories: number;
  totalConnections: number;
}

/**
 * Type legend for the atlas. Every count comes from the real graph payload —
 * nothing is invented. Types absent from the corpus are not shown.
 */
export function GraphLegend({ entries, totalMemories, totalConnections }: GraphLegendProps) {
  const { theme } = useTheme();
  if (entries.length === 0) return null;

  return (
    <section className={styles.legend} aria-label="Memory types in view">
      <header className={styles.header}>
        <h2 className={styles.title}>Atlas</h2>
        <span className={styles.totals}>
          {totalMemories} memories · {totalConnections} connections
        </span>
      </header>
      <ul className={styles.list}>
        {entries.map((entry) => (
          <li key={entry.type} className={styles.item}>
            <span
              className={styles.dot}
              style={{ background: TYPE_TINT_HEX[theme][entry.type] }}
              aria-hidden="true"
            />
            <span className={styles.label}>{MEMORY_TYPE_META[entry.type].label}</span>
            <span className={styles.count}>{entry.count}</span>
          </li>
        ))}
      </ul>
    </section>
  );
}
