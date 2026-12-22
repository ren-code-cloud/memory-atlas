import type { ReactNode } from 'react';
import { Button } from '@/components/atoms/Button/Button';
import { useAuth } from './AuthProvider';
import { LoginScreen } from './LoginScreen';
import styles from './AuthGate.module.css';

/** Holds the application behind a restored session. */
export function AuthGate({ children }: { children: ReactNode }) {
  const { state, logout, retryBootstrap } = useAuth();

  switch (state.status) {
    case 'loading':
      return (
        <div className={`${styles.page} atmosphere`}>
          <p className={styles.status} role="status">
            Restoring session…
          </p>
        </div>
      );

    case 'unauthenticated':
      return <LoginScreen notice={state.notice} />;

    case 'unavailable':
      return (
        <div className={`${styles.page} atmosphere`}>
          <section className={styles.panel} aria-labelledby="outage-title">
            <p className={styles.eyebrow}>Connection problem</p>
            <h1 id="outage-title" className={styles.title}>
              Cannot reach Memory Atlas
            </h1>
            <p className={styles.message} role="alert">
              {state.message}
            </p>
            <div className={styles.actions}>
              <Button variant="solid" onClick={retryBootstrap}>
                Try again
              </Button>
            </div>
          </section>
        </div>
      );

    case 'signing-out':
      return (
        <div className={`${styles.page} atmosphere`}>
          <p className={styles.status} role="status">
            Signing out…
          </p>
        </div>
      );

    case 'logout-unconfirmed':
      return (
        <div className={`${styles.page} atmosphere`}>
          <section className={styles.panel} aria-labelledby="unconfirmed-title">
            <p className={styles.eyebrow}>Sign out not confirmed</p>
            <h1 id="unconfirmed-title" className={styles.title}>
              The server did not confirm sign out
            </h1>
            <p className={styles.message} role="alert">
              {state.message}
            </p>
            <p className={styles.message}>
              This page stays signed out. The server session may still be active
              until sign out succeeds.
            </p>
            <div className={styles.actions}>
              <Button variant="solid" onClick={() => void logout()}>
                Retry sign out
              </Button>
            </div>
          </section>
        </div>
      );

    case 'authenticated':
      return <>{children}</>;
  }
}
