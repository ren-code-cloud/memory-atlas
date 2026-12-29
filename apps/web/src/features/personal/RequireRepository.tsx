import type { ReactNode } from 'react';
import { useRepositoryQuery } from './queries';
import { RepositoryPanel } from './RepositoryPanel';
import styles from './personal.module.css';

/**
 * Shows the repository surface until the owner's personal repository is ready.
 * It never provisions automatically; only the explicit panel action does.
 */
export function RequireRepository({ children }: { children: ReactNode }) {
  const repository = useRepositoryQuery();
  if (repository.data?.status === 'ready') {
    return <>{children}</>;
  }
  return (
    <div className={styles.view}>
      <RepositoryPanel />
    </div>
  );
}
