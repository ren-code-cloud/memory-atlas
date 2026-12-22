import { useQuery } from '@tanstack/react-query';
import { authApi } from './api';
import type { AuthPrincipal } from './types';

/**
 * Query key scoped to both the principal and the current session. A changed
 * identity or a rotated session can never read another one's cached list.
 */
export function sessionsQueryKey(principal: AuthPrincipal) {
  return ['auth', 'sessions', principal.principalId, principal.sessionId] as const;
}

/**
 * Active sessions of the signed-in principal. Manual refresh only: no
 * polling, no window-focus refetch and no automatic retry.
 */
export function useSessionsQuery(principal: AuthPrincipal) {
  return useQuery({
    queryKey: sessionsQueryKey(principal),
    queryFn: () => authApi.sessions(),
    staleTime: 0,
    refetchOnWindowFocus: false,
    retry: false,
  });
}
