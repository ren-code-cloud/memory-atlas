import type { AuthPrincipal, AuthSessionSummary, IssuedSession, LoginCredentials } from './types';

export const AUTH_BASE = '/api/auth';
export const CSRF_COOKIE = 'ma_csrf';
export const CSRF_HEADER = 'x-csrf-token';

export type AuthErrorKind =
  | 'network'
  | 'invalid_request'
  | 'unauthorized'
  | 'forbidden'
  | 'rate_limited'
  | 'unavailable'
  | 'server';

/** Typed failure from the auth runtime. It never carries a secret. */
export class AuthApiError extends Error {
  readonly status: number;
  readonly code: string;
  readonly retryAfterSeconds: number | null;

  constructor(status: number, code: string, retryAfterSeconds: number | null = null) {
    super(`auth request failed with ${status} ${code}`);
    this.name = 'AuthApiError';
    this.status = status;
    this.code = code;
    this.retryAfterSeconds = retryAfterSeconds;
  }

  get kind(): AuthErrorKind {
    if (this.status === 0) return 'network';
    if (this.status === 400) return 'invalid_request';
    if (this.status === 401) return 'unauthorized';
    if (this.status === 403) return 'forbidden';
    if (this.status === 429) return 'rate_limited';
    if (this.status === 503) return 'unavailable';
    return 'server';
  }
}

/** User-facing copy for an auth failure. */
export function describeAuthError(error: unknown): string {
  if (!(error instanceof AuthApiError)) {
    return 'Something went wrong. Try again.';
  }
  switch (error.kind) {
    case 'network':
      return 'Cannot reach the Memory Atlas server. Check that it is running, then try again.';
    case 'invalid_request':
      return 'The request was rejected. Check the email and password, then try again.';
    case 'unauthorized':
      return 'The email or password is incorrect.';
    case 'forbidden':
      return 'The server rejected the request. Reload the page and try again.';
    case 'rate_limited':
      return error.retryAfterSeconds === null
        ? 'Too many attempts. Wait a moment, then try again.'
        : `Too many attempts. Try again in ${error.retryAfterSeconds} seconds.`;
    case 'unavailable':
      return 'The authentication service is busy. Try again shortly.';
    case 'server':
      return 'The server returned an unexpected error. Try again.';
  }
}

/** Reads one cookie value. The CSRF proof is intentionally readable by script. */
export function readCookie(name: string): string | null {
  for (const entry of document.cookie.split(';')) {
    const pair = entry.trim();
    const separator = pair.indexOf('=');
    if (separator === -1) continue;
    if (pair.slice(0, separator) === name) {
      return decodeURIComponent(pair.slice(separator + 1));
    }
  }
  return null;
}

/**
 * Reads the CSRF proof at request time. Refresh rotates the cookie, so a value
 * cached at login would be stale and rejected.
 */
export function currentCsrfToken(): string | null {
  return readCookie(CSRF_COOKIE);
}

interface MeWire {
  session_id: string;
  principal_id: string;
  audience: string;
  request_id: string;
}

interface SessionWire {
  session_id: string;
  expires_at: string;
  idle_expires_at: string;
  principal_id: string;
  audience: string;
}

interface SessionEntryWire {
  session_id: string;
  created_at: string;
  last_used_at: string;
  expires_at: string;
  idle_expires_at: string;
}

function requiredString(value: unknown, field: string): string {
  if (typeof value !== 'string' || value.length === 0) {
    throw new AuthApiError(500, `invalid_${field}`);
  }
  return value;
}

/** Exact canonical UTC shape, a real calendar value and a stable round-trip. */
function requiredTimestamp(value: unknown, field: string): string {
  const text = requiredString(value, field);
  const parsed = new Date(text);
  const canonical =
    CANONICAL_TIMESTAMP.test(text) &&
    !Number.isNaN(parsed.getTime()) &&
    `${parsed.toISOString().slice(0, 19)}Z` === text;
  if (!canonical) {
    throw new AuthApiError(500, `invalid_${field}`);
  }
  return text;
}

const CANONICAL_TIMESTAMP = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}Z$/;function toPrincipal(wire: MeWire): AuthPrincipal {
  return {
    sessionId: requiredString(wire.session_id, 'session_id'),
    principalId: requiredString(wire.principal_id, 'principal_id'),
    audience: requiredString(wire.audience, 'audience'),
  };
}

function toSessionSummary(wire: SessionEntryWire): AuthSessionSummary {
  return {
    sessionId: requiredString(wire.session_id, 'session_id'),
    createdAt: requiredTimestamp(wire.created_at, 'created_at'),
    lastUsedAt: requiredTimestamp(wire.last_used_at, 'last_used_at'),
    expiresAt: requiredTimestamp(wire.expires_at, 'expires_at'),
    idleExpiresAt: requiredTimestamp(wire.idle_expires_at, 'idle_expires_at'),
  };
}

/**
 * Validates the whole list before any of it is trusted. Identifiers must be
 * nonempty and unique. Ownership is never inferred here; the caller compares
 * the current session id explicitly.
 */
function toSessionSummaries(value: unknown): AuthSessionSummary[] {
  if (!Array.isArray(value)) {
    throw new AuthApiError(500, 'invalid_sessions');
  }
  const sessions = value.map((row) => toSessionSummary(row as SessionEntryWire));
  const seen = new Set<string>();
  for (const session of sessions) {
    if (seen.has(session.sessionId)) {
      throw new AuthApiError(500, 'duplicate_session_id');
    }
    seen.add(session.sessionId);
  }
  return sessions;
}

/**
 * Encodes one session identifier as a single safe path segment.
 *
 * The raw identifier must be an opaque token: nonempty, bounded, not a
 * traversal segment, and free of separators, query markers and control
 * characters. Anything else is rejected locally, before any request.
 */
function sessionPathSegment(sessionId: string): string {
  const unsafe =
    sessionId.length === 0 ||
    sessionId.length > 128 ||
    sessionId === '.' ||
    sessionId === '..' ||
    // eslint-disable-next-line no-control-regex -- control characters are the point
    /[/\\?#\u0000-\u001f\u007f]/.test(sessionId);
  if (unsafe) {
    throw new AuthApiError(400, 'invalid_session_id');
  }
  return encodeURIComponent(sessionId);
}

function toIssuedSession(wire: SessionWire): IssuedSession {
  return {
    sessionId: requiredString(wire.session_id, 'session_id'),
    principalId: requiredString(wire.principal_id, 'principal_id'),
    audience: requiredString(wire.audience, 'audience'),
    expiresAt: requiredString(wire.expires_at, 'expires_at'),
    idleExpiresAt: requiredString(wire.idle_expires_at, 'idle_expires_at'),
  };
}

async function request<T>(path: string, init: RequestInit = {}): Promise<T> {
  const headers = new Headers(init.headers);
  if (init.body !== undefined) {
    headers.set('content-type', 'application/json');
  }
  let response: Response;
  try {
    response = await fetch(`${AUTH_BASE}${path}`, {
      ...init,
      headers,
      credentials: 'same-origin',
    });
  } catch {
    throw new AuthApiError(0, 'network');
  }
  if (!response.ok) {
    const body = (await response.json().catch(() => null)) as { error?: unknown } | null;
    const code = typeof body?.error === 'string' ? body.error : 'unknown';
    const retryAfter = Number.parseInt(response.headers.get('retry-after') ?? '', 10);
    throw new AuthApiError(
      response.status,
      code,
      Number.isFinite(retryAfter) ? retryAfter : null,
    );
  }
  if (response.status === 204) {
    return undefined as T;
  }
  return (await response.json()) as T;
}

/** Same-origin typed client for the Rust auth runtime. */
export const authApi = {
  async me(): Promise<AuthPrincipal> {
    return toPrincipal(await request<MeWire>('/me'));
  },

  async sessions(): Promise<AuthSessionSummary[]> {
    return toSessionSummaries(await request<unknown>('/sessions'));
  },

  /**
   * Revokes one session. The CSRF proof is read from the cookie immediately
   * before the request, because refresh rotates it.
   */
  async revokeSession(sessionId: string): Promise<void> {
    const segment = sessionPathSegment(sessionId);
    const csrf = currentCsrfToken();
    await request<void>(`/sessions/${segment}`, {
      method: 'DELETE',
      headers: csrf === null ? {} : { [CSRF_HEADER]: csrf },
    });
  },

  async login(credentials: LoginCredentials): Promise<IssuedSession> {
    return toIssuedSession(
      await request<SessionWire>('/login', {
        method: 'POST',
        body: JSON.stringify(credentials),
      }),
    );
  },

  async logout(): Promise<void> {
    const csrf = currentCsrfToken();
    await request<void>('/logout', {
      method: 'POST',
      headers: csrf === null ? {} : { [CSRF_HEADER]: csrf },
    });
  },
};
