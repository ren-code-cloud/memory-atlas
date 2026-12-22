/** Typed auth domain shared by the client, provider and screens. */

/** The signed-in human, resolved from the Rust auth runtime. */
export interface AuthPrincipal {
  sessionId: string;
  principalId: string;
  audience: string;
}

/** A freshly issued session. The principal fields mirror the /me contract. */
export interface IssuedSession extends AuthPrincipal {
  expiresAt: string;
  idleExpiresAt: string;
}

/** One active session from GET /api/auth/sessions. */
export interface AuthSessionSummary {
  sessionId: string;
  createdAt: string;
  lastUsedAt: string;
  expiresAt: string;
  idleExpiresAt: string;
}

/** Credentials accepted by POST /api/auth/login. */
export interface LoginCredentials {
  email: string;
  password: string;
}

/**
 * Auth state machine. Loading is a distinct state so the gate never flashes
 * the login form while an existing session is being restored.
 *
 * Every post-restoration state is explicit:
 * - `unavailable` is a recoverable /me failure, never a signed-out claim.
 * - `signing-out` conceals protected UI the moment logout begins.
 * - `logout-unconfirmed` keeps protected UI concealed when the server logout
 *   did not succeed, so success is never reported falsely.
 */
export type AuthState =
  | { status: 'loading' }
  | { status: 'authenticated'; principal: AuthPrincipal }
  | { status: 'unauthenticated'; notice: string | null }
  | { status: 'unavailable'; message: string }
  | { status: 'signing-out' }
  | { status: 'logout-unconfirmed'; message: string };
