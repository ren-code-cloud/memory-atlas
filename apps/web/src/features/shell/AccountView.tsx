import { useAuth } from '@/features/auth';
import { IdentifierField } from './IdentifierField';
import styles from './views.module.css';

/**
 * Read-only account details from /api/auth/me. No cookie value, session
 * secret or CSRF token ever reaches this view, and no field absent from the
 * API is inferred.
 */
export function AccountView() {
  const { state } = useAuth();
  if (state.status !== 'authenticated') return null;
  const { principal } = state;

  return (
    <div className={styles.view}>
      <header className={styles.viewHeader}>
        <p className={styles.eyebrow}>Account</p>
        <h2 className={styles.heading}>Your account</h2>
        <p className={styles.lede}>
          Read-only details for the session signed in on this browser.
        </p>
      </header>

      <section className={styles.panel} aria-labelledby="account-identity">
        <div className={styles.panelHeader}>
          <h3 id="account-identity" className={styles.panelTitle}>
            Identity
          </h3>
          <span className={styles.statusPill}>Active</span>
        </div>
        <dl className={styles.details}>
          <div className={styles.detailRow}>
            <dt>Principal type</dt>
            <dd>Human account</dd>
          </div>
          <div className={styles.detailRow}>
            <dt>Principal identifier</dt>
            <dd>
              <IdentifierField value={principal.principalId} label="principal identifier" />
            </dd>
          </div>
          <div className={styles.detailRow}>
            <dt>Audience</dt>
            <dd>{principal.audience}</dd>
          </div>
          <div className={styles.detailRow}>
            <dt>Session identifier</dt>
            <dd>
              <IdentifierField value={principal.sessionId} label="session identifier" />
            </dd>
          </div>
        </dl>
        <p className={styles.footnote}>
          Session expiry and rotation are managed by the Memory Atlas server.
          This page cannot edit your account.
        </p>
      </section>
    </div>
  );
}
