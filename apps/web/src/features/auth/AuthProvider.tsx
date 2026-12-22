import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from 'react';
import { useQueryClient } from '@tanstack/react-query';
import { AuthApiError, authApi, describeAuthError } from './api';
import type { AuthPrincipal, AuthState, LoginCredentials } from './types';

interface AuthContextValue {
  state: AuthState;
  login: (credentials: LoginCredentials) => Promise<void>;
  logout: () => Promise<void>;
  retryBootstrap: () => void;
  /**
   * One bounded /me recheck. Resolves `valid` when identity is confirmed,
   * `expired` when the runtime rejects it (the gate then shows the expired
   * state), and `unavailable` for a transient failure that changes nothing.
   */
  revalidateSession: () => Promise<'valid' | 'expired' | 'unavailable'>;
}

const AuthContext = createContext<AuthContextValue | null>(null);

const EXPIRED_NOTICE = 'Your session expired. Sign in again.';

/**
 * Owns the browser session. It resolves the existing cookie session on mount,
 * keeps the auth state machine, and clears every user-specific query cache
 * whenever the signed-in principal changes or logout begins.
 *
 * A monotonic generation guards every async transition. A response that
 * belongs to an older generation can never restore protected UI, so a slow
 * /me or login reply cannot resurrect a session after logout started.
 */
export function AuthProvider({ children }: { children: ReactNode }) {
  const queryClient = useQueryClient();
  const [state, setState] = useState<AuthState>({ status: 'loading' });
  const [bootstrapAttempt, setBootstrapAttempt] = useState(0);
  const principalRef = useRef<string | null>(null);
  const hadPrincipalRef = useRef(false);
  const generationRef = useRef(0);

  const beginTransition = useCallback((): number => {
    generationRef.current += 1;
    return generationRef.current;
  }, []);

  const clearUserData = useCallback(() => {
    // Memories belong to one identity. Never let them survive a change.
    queryClient.clear();
    principalRef.current = null;
  }, [queryClient]);

  const adopt = useCallback(
    (principal: AuthPrincipal | null, notice: string | null = null) => {
      const next = principal?.principalId ?? null;
      if (principalRef.current !== next) {
        clearUserData();
      }
      principalRef.current = next;
      if (principal) {
        hadPrincipalRef.current = true;
      }
      setState(
        principal
          ? { status: 'authenticated', principal }
          : { status: 'unauthenticated', notice },
      );
    },
    [clearUserData],
  );

  // Session restoration on application initialization, and on explicit retry.
  useEffect(() => {
    let active = true;
    const generation = generationRef.current;
    setState({ status: 'loading' });
    authApi.me().then(
      (principal) => {
        if (active && generationRef.current === generation) adopt(principal);
      },
      (error: unknown) => {
        if (!active || generationRef.current !== generation) return;
        if (error instanceof AuthApiError && error.kind === 'unauthorized') {
          // No valid session is a normal signed-out state, not a failure.
          const notice = hadPrincipalRef.current ? EXPIRED_NOTICE : null;
          hadPrincipalRef.current = false;
          adopt(null, notice);
        } else {
          setState({ status: 'unavailable', message: describeAuthError(error) });
        }
      },
    );
    return () => {
      active = false;
    };
  }, [adopt, bootstrapAttempt]);

  const login = useCallback(
    async (credentials: LoginCredentials) => {
      const generation = beginTransition();
      const issued = await authApi.login(credentials);
      // A superseded reply (for example after a logout) is discarded.
      if (generationRef.current === generation) adopt(issued);
    },
    [adopt, beginTransition],
  );

  const logout = useCallback(async () => {
    const generation = beginTransition();
    // Conceal protected UI and drop user-scoped caches before the request.
    clearUserData();
    setState({ status: 'signing-out' });
    try {
      await authApi.logout();
    } catch (error) {
      if (generationRef.current !== generation) return;
      if (error instanceof AuthApiError && error.kind === 'unauthorized') {
        // The server already considers the session invalid.
        hadPrincipalRef.current = false;
        setState({ status: 'unauthenticated', notice: EXPIRED_NOTICE });
        return;
      }
      // The server logout did not succeed. Never claim it did.
      setState({ status: 'logout-unconfirmed', message: describeAuthError(error) });
      return;
    }
    if (generationRef.current !== generation) return;
    hadPrincipalRef.current = false;
    setState({ status: 'unauthenticated', notice: null });
  }, [beginTransition, clearUserData]);

  const retryBootstrap = useCallback(
    () => setBootstrapAttempt((attempt) => attempt + 1),
    [],
  );

  const revalidateSession = useCallback(async (): Promise<
    'valid' | 'expired' | 'unavailable'
  > => {
    const generation = beginTransition();
    try {
      const principal = await authApi.me();
      if (generationRef.current !== generation) return 'unavailable';
      adopt(principal);
      return 'valid';
    } catch (error) {
      if (generationRef.current !== generation) return 'unavailable';
      if (error instanceof AuthApiError && error.kind === 'unauthorized') {
        hadPrincipalRef.current = false;
        clearUserData();
        setState({ status: 'unauthenticated', notice: EXPIRED_NOTICE });
        return 'expired';
      }
      // Authentication cannot be confirmed. Conceal protected content behind
      // the existing outage screen rather than trusting stale state.
      setState({ status: 'unavailable', message: describeAuthError(error) });
      return 'unavailable';
    }
  }, [adopt, beginTransition, clearUserData]);

  const value = useMemo<AuthContextValue>(
    () => ({ state, login, logout, retryBootstrap, revalidateSession }),
    [state, login, logout, retryBootstrap, revalidateSession],
  );

  return <AuthContext.Provider value={value}>{children}</AuthContext.Provider>;
}

export function useAuth(): AuthContextValue {
  const value = useContext(AuthContext);
  if (!value) throw new Error('useAuth must be used within AuthProvider');
  return value;
}
