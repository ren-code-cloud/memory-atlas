import { useCallback, useEffect, useMemo, useRef, useState, type KeyboardEvent } from 'react';
import { useQueryClient } from '@tanstack/react-query';
import {
  AuthApiError,
  authApi,
  describeAuthError,
  sessionsQueryKey,
  useAuth,
  useSessionsQuery,
  type AuthPrincipal,
  type AuthSessionSummary,
} from '@/features/auth';
import { IdentifierField } from './IdentifierField';
import { shortenIdentifier } from './navigation';
import styles from './sessions.module.css';

/** Active-session management. Read-only for the current session, revocable for the rest. */
export function SessionsView() {
  const { state } = useAuth();
  if (state.status !== 'authenticated') return null;
  return <SessionsPanel principal={state.principal} />;
}

interface Outcome {
  tone: 'info' | 'error';
  message: string;
}

/** What the rendered list actually is, never what it was last time. */
type ListFreshness = 'loading' | 'refreshing' | 'fresh' | 'stale' | 'unavailable';

function SessionsPanel({ principal }: { principal: AuthPrincipal }) {
  const queryClient = useQueryClient();
  const { logout, revalidateSession } = useAuth();
  const { data, error, isPending, isFetching, refetch } = useSessionsQuery(principal);
  const [target, setTarget] = useState<AuthSessionSummary | null>(null);
  const [outcome, setOutcome] = useState<Outcome | null>(null);
  const [busy, setBusy] = useState(false);
  const [revalidating, setRevalidating] = useState(false);
  const [retryAfter, setRetryAfter] = useState<number | null>(null);
  const [revalidatedFor, setRevalidatedFor] = useState<string | null>(null);
  const submittingRef = useRef(false);
  const revalidatingRef = useRef(false);
  const revalidatedErrorRef = useRef<unknown>(null);
  const attemptRef = useRef(0);
  const dialogRef = useRef<HTMLDivElement>(null);
  const cancelRef = useRef<HTMLButtonElement>(null);
  const triggerRef = useRef<HTMLButtonElement | null>(null);

  const sessions = useMemo(() => data ?? [], [data]);
  const current = sessions.find((session) => session.sessionId === principal.sessionId) ?? null;
  const others = useMemo(
    () =>
      sessions
        .filter((session) => session.sessionId !== principal.sessionId)
        .sort((a, b) => {
          // ISO UTC timestamps sort chronologically as text.
          const activity = b.lastUsedAt.localeCompare(a.lastUsedAt);
          return activity !== 0 ? activity : a.sessionId.localeCompare(b.sessionId);
        }),
    [sessions, principal.sessionId],
  );

  // Explicit freshness. Cached rows are never presented as current when the
  // latest refresh failed.
  const freshness: ListFreshness = isPending
    ? 'loading'
    : error !== null
      ? data !== undefined
        ? 'stale'
        : 'unavailable'
      : isFetching
        ? 'refreshing'
        : data !== undefined
          ? 'fresh'
          : 'unavailable';
  // The current session is associated by exact id, never by list position.
  const associationMatches = data !== undefined && current !== null;
  const delayed = retryAfter !== null && retryAfter > 0;
  // Mutations are allowed only on a fully reconciled, freshly fetched list.
  const safeToMutate =
    freshness === 'fresh' && associationMatches && !delayed && !revalidating;

  // Cancels in-flight reads when this view is left.
  useEffect(() => {
    const key = sessionsQueryKey(principal);
    return () => {
      void queryClient.cancelQueries({ queryKey: key });
    };
  }, [principal.principalId, principal.sessionId, queryClient]);

  // A changed identity keeps neither a confirmation nor an old message, and
  // supersedes callbacks from the previous association.
  useEffect(() => {
    attemptRef.current += 1;
    setTarget(null);
    setOutcome(null);
  }, [principal.principalId, principal.sessionId]);

  // A confirmation target that is no longer safe is invalidated. A mere
  // Retry-After delay keeps the dialog open with its action disabled.
  useEffect(() => {
    if (target !== null && !(freshness === 'fresh' && associationMatches)) {
      setTarget(null);
    }
  }, [target, freshness, associationMatches]);

  /**
   * One bounded revalidation. The ref makes it exclusive across both callers,
   * the error identity makes it once per failed operation, and the provider's
   * generation guard discards superseded replies.
   */
  const revalidateOnce = useCallback(
    (onResult?: (result: 'valid' | 'expired' | 'unavailable') => void) => {
      if (revalidatingRef.current) return;
      revalidatingRef.current = true;
      setRevalidating(true);
      void revalidateSession()
        .then((result) => onResult?.(result))
        .finally(() => {
          revalidatingRef.current = false;
          setRevalidating(false);
        });
    },
    [revalidateSession],
  );

  // Session-list failures are handled even when cached data exists. A 401 or
  // an ambiguous 500 triggers exactly one /me revalidation.
  useEffect(() => {
    if (error === null) {
      revalidatedErrorRef.current = null;
      return;
    }
    if (revalidatedErrorRef.current === error) return;
    const apiError = error instanceof AuthApiError ? error : null;
    if (apiError?.retryAfterSeconds !== null && apiError?.retryAfterSeconds !== undefined) {
      setRetryAfter(apiError.retryAfterSeconds);
    }
    const ambiguous = apiError !== null && (apiError.status === 401 || apiError.status === 500);
    if (!ambiguous || revalidatingRef.current) return;
    revalidatedErrorRef.current = error;
    revalidateOnce((result) => {
      if (submittingRef.current) return;
      if (result === 'valid') {
        setOutcome({
          tone: 'error',
          message:
            'Your sign-in was re-checked and is still valid. The list above may be out of date.',
        });
      } else if (result === 'unavailable') {
        setOutcome({
          tone: 'error',
          message: 'Your sign-in could not be re-checked. Protected data stays hidden until it is.',
        });
      }
      // 'expired' transitions the gate to the sign-in screen.
    });
  }, [error, revalidateOnce]);

  // Missing current session: one bounded revalidation per list snapshot.
  const snapshotKey = data === undefined ? null : data.map((session) => session.sessionId).join(',');
  useEffect(() => {
    if (snapshotKey === null || current !== null) return;
    if (revalidatedFor === snapshotKey) return;
    if (revalidatingRef.current) return;
    setRevalidatedFor(snapshotKey);
    revalidateOnce();
  }, [snapshotKey, current, revalidatedFor, revalidateOnce]);

  // Live Retry-After countdown. Actions stay blocked until it reaches 0.
  useEffect(() => {
    if (retryAfter === null || retryAfter <= 0) return;
    const timer = window.setTimeout(() => setRetryAfter(retryAfter - 1), 1000);
    return () => window.clearTimeout(timer);
  }, [retryAfter]);

  const closeDialog = useCallback(() => {
    setTarget(null);
    triggerRef.current?.focus();
  }, []);

  useEffect(() => {
    if (target) cancelRef.current?.focus();
  }, [target]);

  const onDialogKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    if (event.key === 'Escape') {
      event.stopPropagation();
      closeDialog();
      return;
    }
    if (event.key !== 'Tab') return;
    const focusable = dialogRef.current?.querySelectorAll<HTMLElement>('button:not([disabled])');
    if (!focusable || focusable.length === 0) return;
    const first = focusable[0];
    const last = focusable[focusable.length - 1];
    if (event.shiftKey && document.activeElement === first) {
      event.preventDefault();
      last.focus();
    } else if (!event.shiftKey && document.activeElement === last) {
      event.preventDefault();
      first.focus();
    }
  };

  const openDialog = (session: AuthSessionSummary, trigger: HTMLButtonElement) => {
    triggerRef.current = trigger;
    setOutcome(null);
    setTarget(session);
  };

  const confirmRevocation = async () => {
    if (!target || submittingRef.current || delayed || !safeToMutate) return;
    submittingRef.current = true;
    const attempt = attemptRef.current + 1;
    attemptRef.current = attempt;
    const superseded = () => attemptRef.current !== attempt;
    setBusy(true);
    setOutcome(null);
    const session = target;
    try {
      await authApi.revokeSession(session.sessionId);
      if (superseded()) return;
      setTarget(null);
      await queryClient.invalidateQueries({ queryKey: sessionsQueryKey(principal) });
      if (superseded()) return;
      // An awaited refetch can resolve with an error, so inspect the state.
      const state = queryClient.getQueryState(sessionsQueryKey(principal));
      setOutcome(
        state?.status === 'error'
          ? {
              tone: 'error',
              message:
                'Session revoked, but the list could not be refreshed. It may be out of date.',
            }
          : { tone: 'info', message: 'Session revoked.' },
      );
    } catch (cause) {
      if (superseded()) return;
      const apiError = cause instanceof AuthApiError ? cause : null;
      if (apiError?.kind === 'unauthorized') {
        // A 401 can mean the current session died OR only the target is gone.
        setTarget(null);
        const result = await revalidateSession();
        if (superseded()) return;
        if (result === 'valid') {
          setOutcome({
            tone: 'error',
            message: 'That session is no longer available. Your sign-in is still valid.',
          });
          void queryClient.invalidateQueries({ queryKey: sessionsQueryKey(principal) });
        }
      } else if (apiError?.kind === 'forbidden') {
        setTarget(null);
        setOutcome({
          tone: 'error',
          message: 'The server rejected the request. Refresh the page and try again.',
        });
      } else if (apiError?.kind === 'rate_limited') {
        if (apiError.retryAfterSeconds !== null) setRetryAfter(apiError.retryAfterSeconds);
        setOutcome({
          tone: 'error',
          message: 'Too many attempts. Wait for the countdown, then try again.',
        });
      } else {
        setTarget(null);
        const result = await refetch();
        if (superseded()) return;
        setOutcome(
          result.isError
            ? {
                tone: 'error',
                message:
                  'Could not confirm the revocation, and the session list could not be refreshed.',
              }
            : {
                tone: 'error',
                message:
                  'Could not confirm the revocation. The list was refreshed; check it before trying again.',
              },
        );
      }
    } finally {
      submittingRef.current = false;
      setBusy(false);
    }
  };

  return (
    <div className={styles.view}>
      <header className={styles.viewHeader}>
        <p className={styles.eyebrow}>Sessions</p>
        <h2 className={styles.heading}>Active sessions</h2>
        <p className={styles.lede}>
          Every browser signed in to this account. Revoke one you no longer use.
        </p>
      </header>

      <section className={styles.panel} aria-labelledby="sessions-panel-title">
        <div className={styles.panelHeader}>
          <h3 id="sessions-panel-title" className={styles.panelTitle}>
            Your sessions
          </h3>
          <button
            type="button"
            className={styles.secondary}
            onClick={() => void refetch()}
            disabled={isFetching || delayed}
            aria-busy={isFetching}
          >
            {isFetching ? 'Refreshing…' : 'Refresh'}
          </button>
        </div>

        {freshness === 'loading' && (
          <p className={styles.stateText} role="status">
            Loading sessions…
          </p>
        )}

        {freshness === 'unavailable' && (
          <div className={styles.stateBlock} role="alert">
            <p>{error === null ? 'The session list is unavailable.' : describeAuthError(error)}</p>
            <button type="button" className={styles.secondary} onClick={() => void refetch()}>
              Try again
            </button>
          </div>
        )}

        {freshness === 'stale' && (
          <div className={styles.staleBlock} role="status">
            <p>
              The session list could not be refreshed. The last known list is shown and may be out
              of date.
            </p>
            <button
              type="button"
              className={styles.secondary}
              onClick={() => void refetch()}
              disabled={isFetching || delayed}
            >
              Try again
            </button>
          </div>
        )}

        {data !== undefined && (
          <>
            {!associationMatches && (
              <p className={styles.warning} role="status">
                This browser's session is missing from the server list. Re-checking your
                sign-in before any change is allowed.
              </p>
            )}
            <ul
              className={styles.sessionList}
              data-stale={freshness === 'stale' ? 'true' : undefined}
              aria-describedby={freshness === 'stale' ? 'sessions-stale-note' : undefined}
            >
              {current && (
                <SessionCard session={current} current onSignOut={() => void logout()} />
              )}
              {others.map((session) => (
                <SessionCard
                  key={session.sessionId}
                  session={session}
                  disabled={!safeToMutate}
                  onRevoke={(trigger) => openDialog(session, trigger)}
                />
              ))}
            </ul>
            {others.length === 0 && <p className={styles.empty}>No other active sessions.</p>}
            {freshness === 'stale' && (
              <span id="sessions-stale-note" className="visually-hidden">
                This list is the last known data and is not current.
              </span>
            )}
          </>
        )}

        {outcome && (
          <p
            className={styles.outcome}
            data-tone={outcome.tone}
            role={outcome.tone === 'error' ? 'alert' : 'status'}
          >
            {outcome.message}
          </p>
        )}
        {delayed && (
          <p className={styles.stateText} role="status" aria-live="polite">
            Too many attempts. You can try again in {retryAfter} seconds.
          </p>
        )}
      </section>

      {target && (
        <div
          className={styles.backdrop}
          onClick={(event) => {
            if (event.target === event.currentTarget) closeDialog();
          }}
        >
          <div
            ref={dialogRef}
            role="dialog"
            aria-modal="true"
            aria-labelledby="revoke-title"
            aria-describedby="revoke-description"
            className={styles.dialog}
            onKeyDown={onDialogKeyDown}
          >
            <h3 id="revoke-title" className={styles.panelTitle}>
              Revoke this session?
            </h3>
            <p id="revoke-description" className={styles.dialogText}>
              The session signed in on{' '}
              <time dateTime={target.createdAt} title={target.createdAt}>
                {formatSessionDate(target.createdAt)}
              </time>{' '}
              with identifier{' '}
              <code className={styles.inlineCode}>{shortenIdentifier(target.sessionId)}</code> will
              be signed out. This cannot be undone.
            </p>
            <div className={styles.dialogActions}>
              <button
                ref={cancelRef}
                type="button"
                className={styles.secondary}
                onClick={closeDialog}
              >
                Cancel
              </button>
              <button
                type="button"
                className={styles.danger}
                onClick={() => void confirmRevocation()}
                disabled={busy || delayed}
              >
                {busy ? 'Revoking…' : 'Revoke session'}
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}

function SessionCard({
  session,
  current = false,
  disabled = false,
  onSignOut,
  onRevoke,
}: {
  session: AuthSessionSummary;
  current?: boolean;
  disabled?: boolean;
  onSignOut?: () => void;
  onRevoke?: (trigger: HTMLButtonElement) => void;
}) {
  return (
    <li className={styles.sessionCard} data-current={current ? 'true' : undefined}>
      <div className={styles.sessionTop}>
        <div className={styles.sessionMeta}>
          <span className={styles.sessionLabel}>
            {current ? 'This browser' : 'Another session'}
          </span>
          {current && <span className={styles.currentBadge}>Current session</span>}
        </div>
        {current ? (
          <button type="button" className={styles.secondary} onClick={onSignOut}>
            Sign out
          </button>
        ) : (
          <button
            type="button"
            className={styles.danger}
            disabled={disabled}
            onClick={(event) => onRevoke?.(event.currentTarget)}
          >
            Revoke
          </button>
        )}
      </div>
      <dl className={styles.sessionDates}>
        <DateRow label="Signed in" value={session.createdAt} />
        <DateRow label="Last activity" value={session.lastUsedAt} />
        <DateRow label="Expires" value={session.expiresAt} />
        <DateRow label="Inactive expiry" value={session.idleExpiresAt} />
      </dl>
      <IdentifierField value={session.sessionId} label="session identifier" />
    </li>
  );
}

function DateRow({ label, value }: { label: string; value: string }) {
  return (
    <div className={styles.dateRow}>
      <dt>{label}</dt>
      <dd>
        <time dateTime={value} title={value}>
          {formatSessionDate(value)}
        </time>
      </dd>
    </div>
  );
}

/** Localized readable time. The exact UTC value stays in `dateTime` and `title`. */
function formatSessionDate(value: string): string {
  return new Intl.DateTimeFormat(undefined, {
    dateStyle: 'medium',
    timeStyle: 'short',
  }).format(new Date(value));
}
