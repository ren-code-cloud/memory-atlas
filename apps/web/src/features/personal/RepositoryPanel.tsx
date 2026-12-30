import { Button } from '@/components/atoms/Button/Button';
import { describePersonalError } from './api';
import { useProvisionRepository, useRepositoryQuery } from './queries';
import styles from './personal.module.css';

const COPY = {
  not_provisioned:
    'Create a repository to store your memories on this machine.',
  provisioning: 'Creating your repository…',
  provisioning_failed:
    'Could not create the repository. Your existing data is unchanged.',
  ready: 'Your personal repository is open and ready.',
} as const;

/** Repository availability and the one explicit provisioning action. */
export function RepositoryPanel({ compact = false }: { compact?: boolean }) {
  const repository = useRepositoryQuery();
  const provision = useProvisionRepository();

  if (repository.isLoading) {
    return (
      <section className={styles.panel} aria-label="Personal repository">
        <p className={styles.muted} role="status">
          Checking your local repository…
        </p>
      </section>
    );
  }

  if (repository.isError || !repository.data) {
    return (
      <section className={styles.panel} aria-label="Personal repository">
        <p className={styles.error} role="alert">
          {describePersonalError(repository.error)}
        </p>
        <div className={styles.actions}>
          <Button variant="ghost" onClick={() => void repository.refetch()}>
            Try again
          </Button>
        </div>
      </section>
    );
  }

  const status = repository.data.status;
  const ready = status === 'ready';

  return (
    <section className={styles.panel} aria-labelledby="repository-title">
      <div className={styles.panelHeader}>
        <h2 id="repository-title" className={styles.panelTitle}>
          Personal repository
        </h2>
        <span
          className={`${styles.pill} ${ready ? styles.pillReady : styles.pillWarn}`}
          data-testid="repository-status"
        >
          {status.replace(/_/g, ' ')}
        </span>
      </div>
      {!compact && <p className={styles.lede}>{COPY[status]}</p>}
      {provision.isError && (
        <p className={styles.error} role="alert">
          {describePersonalError(provision.error)}
        </p>
      )}
      <div className={styles.actions}>
        {status === 'not_provisioned' && (
          <Button
            variant="solid"
            disabled={provision.isPending}
            onClick={() => provision.mutate()}
          >
            {provision.isPending ? 'Creating…' : 'Create my repository'}
          </Button>
        )}
        {status === 'provisioning' && (
          <Button variant="ghost" onClick={() => void repository.refetch()}>
            Check again
          </Button>
        )}
        {status === 'provisioning_failed' && (
          <Button
            variant="solid"
            disabled={provision.isPending}
            onClick={() => provision.mutate()}
          >
            {provision.isPending ? 'Retrying…' : 'Retry provisioning'}
          </Button>
        )}
        {ready && (
          <Button variant="quiet" onClick={() => void repository.refetch()}>
            Recheck
          </Button>
        )}
      </div>
    </section>
  );
}
