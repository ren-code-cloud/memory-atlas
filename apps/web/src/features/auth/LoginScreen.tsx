import { useEffect, useRef, useState, type FormEvent } from 'react';
import { Button } from '@/components/atoms/Button/Button';
import { AuthMark } from './AuthMark';
import { useAuth } from './AuthProvider';
import { AuthApiError, describeAuthError } from './api';
import styles from './LoginScreen.module.css';

/** Responsive sign-in surface for the local auth runtime. */
export function LoginScreen({ notice }: { notice: string | null }) {
  const { login } = useAuth();
  const [email, setEmail] = useState('');
  const [password, setPassword] = useState('');
  const [passwordVisible, setPasswordVisible] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [pending, setPending] = useState(false);
  const [retryAfter, setRetryAfter] = useState<number | null>(null);
  // State updates are batched, so a ref is the synchronous duplicate guard
  // for click and Enter submissions in the same tick.
  const submittingRef = useRef(false);

  const delayed = retryAfter !== null && retryAfter > 0;
  const blocked = pending || delayed;

  // Live Retry-After countdown. Submissions stay blocked until it reaches 0.
  useEffect(() => {
    if (retryAfter === null || retryAfter <= 0) return;
    const timer = window.setTimeout(() => setRetryAfter(retryAfter - 1), 1000);
    return () => window.clearTimeout(timer);
  }, [retryAfter]);

  async function onSubmit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (submittingRef.current || blocked) return;
    submittingRef.current = true;
    setPending(true);
    setError(null);
    try {
      await login({ email: email.trim(), password });
    } catch (cause) {
      if (
        cause instanceof AuthApiError &&
        cause.kind === 'rate_limited' &&
        cause.retryAfterSeconds !== null
      ) {
        setRetryAfter(cause.retryAfterSeconds);
      }
      setError(describeAuthError(cause));
      setPending(false);
      submittingRef.current = false;
    }
  }

  return (
    <div className={`${styles.page} atmosphere`}>
      <main className={styles.panel}>
        <header className={styles.brand}>
          <AuthMark />
          <span className={styles.brandName}>Memory Atlas</span>
          <span className={styles.brandTag}>Personal</span>
        </header>

        <div className={styles.intro}>
          <h1 className={styles.title}>Sign in</h1>
          <p className={styles.subtitle}>Your memories stay on this machine.</p>
        </div>

        {notice !== null && (
          <p className={styles.notice} role="status">
            {notice}
          </p>
        )}

        <form className={styles.form} onSubmit={onSubmit}>
          <label className={styles.field}>
            <span className={styles.label}>Email</span>
            <input
              className={styles.input}
              type="email"
              name="email"
              autoComplete="username"
              value={email}
              onChange={(event) => setEmail(event.target.value)}
              required
              autoFocus
            />
          </label>

          <label className={styles.field}>
            <span className={styles.label}>Password</span>
            <span className={styles.passwordField}>
              <input
                className={styles.input}
                id="login-password"
                type={passwordVisible ? 'text' : 'password'}
                name="password"
                autoComplete="current-password"
                value={password}
                onChange={(event) => setPassword(event.target.value)}
                required
              />
              <button
                type="button"
                className={styles.reveal}
                aria-pressed={passwordVisible}
                aria-controls="login-password"
                aria-label={passwordVisible ? 'Hide password' : 'Show password'}
                onClick={() => setPasswordVisible((visible) => !visible)}
              >
                {passwordVisible ? 'Hide' : 'Show'}
              </button>
            </span>
          </label>

          {error !== null && (
            <p className={styles.error} role="alert">
              {error}
            </p>
          )}

          {delayed && (
            <p className={styles.notice} role="status" aria-live="polite">
              Too many attempts. You can try again in {retryAfter} seconds.
            </p>
          )}

          <div className={styles.actions}>
            <Button type="submit" variant="solid" disabled={blocked}>
              {pending ? 'Signing in…' : 'Sign in'}
            </Button>
          </div>
        </form>

        <p className={styles.footnote}>Local-first. No cloud account required.</p>
      </main>
    </div>
  );
}
