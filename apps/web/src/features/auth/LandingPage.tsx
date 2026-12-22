import { useState } from 'react';
import { Button } from '@/components/atoms/Button/Button';
import { AuthMark } from './AuthMark';
import { useAuth } from './AuthProvider';
import { describeAuthError } from './api';
import styles from './LandingPage.module.css';

/**
 * The authenticated landing surface. The Explorer and Archive are deliberately
 * not mounted here: their legacy memory queries are unauthenticated and stay
 * closed until authenticated replacement APIs exist.
 */
export function LandingPage() {
  const { state, logout } = useAuth();
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string | null>(null);

  if (state.status !== 'authenticated') return null;
  const { principal } = state;

  async function onSignOut() {
    if (pending) return;
    setPending(true);
    setError(null);
    try {
      await logout();
    } catch (cause) {
      setError(describeAuthError(cause));
      setPending(false);
    }
  }

  return (
    <div className={`${styles.page} atmosphere`}>
      <header className={styles.header}>
        <div className={styles.brand}>
          <AuthMark size={22} />
          <span className={styles.brandName}>Memory Atlas</span>
        </div>
        <Button variant="ghost" onClick={onSignOut} disabled={pending}>
          {pending ? 'Signing out…' : 'Sign out'}
        </Button>
      </header>

      <main className={styles.main}>
        <section className={styles.panel} aria-labelledby="landing-title">
          <p className={styles.eyebrow}>Authenticated session</p>
          <h1 id="landing-title" className={styles.title}>
            Welcome back.
          </h1>
          <p className={styles.lede}>
            This browser is signed in to the local Memory Atlas runtime.
          </p>

          <dl className={styles.meta}>
            <div className={styles.metaRow}>
              <dt>Principal</dt>
              <dd>{principal.principalId}</dd>
            </div>
            <div className={styles.metaRow}>
              <dt>Audience</dt>
              <dd>{principal.audience}</dd>
            </div>
            <div className={styles.metaRow}>
              <dt>Session</dt>
              <dd>{principal.sessionId.slice(0, 12)}…</dd>
            </div>
          </dl>

          {error !== null && (
            <p className={styles.error} role="alert">
              {error}
            </p>
          )}

          <p className={styles.note}>
            The memory explorer and archive stay closed here until their
            authenticated replacement APIs are available. Their source is
            preserved.
          </p>
        </section>
      </main>
    </div>
  );
}
