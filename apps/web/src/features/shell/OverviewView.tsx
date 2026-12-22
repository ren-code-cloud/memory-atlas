import { useAuth } from '@/features/auth';
import { IdentifierField } from './IdentifierField';
import styles from './views.module.css';

/**
 * Authenticated home. It shows only data the auth runtime actually returned:
 * no invented memories, counts, projects or activity.
 */
export function OverviewView({ onOpenAccount }: { onOpenAccount: () => void }) {
  const { state } = useAuth();
  if (state.status !== 'authenticated') return null;
  const { principal } = state;

  return (
    <div className={styles.view}>
      <header className={styles.viewHeader}>
        <p className={styles.eyebrow}>Overview</p>
        <h2 className={styles.heading}>Welcome to Memory Atlas</h2>
        <p className={styles.lede}>
          A local workspace for the memories you build with your AI tools.
        </p>
      </header>

      <section className={styles.panel} aria-labelledby="overview-session">
        <div className={styles.panelHeader}>
          <h3 id="overview-session" className={styles.panelTitle}>
            Current session
          </h3>
          <span className={styles.statusPill}>Active</span>
        </div>
        <dl className={styles.details}>
          <div className={styles.detailRow}>
            <dt>Signed in as</dt>
            <dd>
              <IdentifierField value={principal.principalId} label="principal identifier" />
            </dd>
          </div>
          <div className={styles.detailRow}>
            <dt>Audience</dt>
            <dd>{principal.audience}</dd>
          </div>
          <div className={styles.detailRow}>
            <dt>Session</dt>
            <dd>
              <IdentifierField value={principal.sessionId} label="session identifier" />
            </dd>
          </div>
        </dl>
        <a
          className={styles.textLink}
          href="#/account"
          onClick={(event) => {
            event.preventDefault();
            onOpenAccount();
          }}
        >
          View account details
        </a>
      </section>

      <section className={styles.empty} aria-labelledby="overview-memories">
        <h3 id="overview-memories" className={styles.panelTitle}>
          Memories
        </h3>
        <p className={styles.emptyText}>
          Nothing to show yet. Your memories will appear here once the
          authenticated memory APIs are available in this build.
        </p>
      </section>
    </div>
  );
}
