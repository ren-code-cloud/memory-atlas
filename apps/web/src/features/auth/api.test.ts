import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import {
  AuthApiError,
  authApi,
  currentCsrfToken,
  describeAuthError,
} from './api';

function jsonResponse(body: unknown, status = 200, headers: Record<string, string> = {}) {
  return Promise.resolve({
    ok: status >= 200 && status < 300,
    status,
    headers: new Headers(headers),
    json: () => Promise.resolve(body),
  });
}

function emptyResponse(status: number) {
  return Promise.resolve({
    ok: status >= 200 && status < 300,
    status,
    headers: new Headers(),
    json: () => Promise.reject(new Error('no body')),
  });
}

type Handler = (path: string, init?: RequestInit) => Promise<unknown>;

let handler: Handler;
const fetchMock = vi.fn((input: RequestInfo | URL, init?: RequestInit) =>
  handler(String(input), init),
);

beforeEach(() => {
  document.cookie = 'ma_csrf=; expires=Thu, 01 Jan 1970 00:00:00 GMT; path=/';
  fetchMock.mockClear();
  vi.stubGlobal('fetch', fetchMock as unknown as typeof fetch);
});

afterEach(() => {
  vi.unstubAllGlobals();
});

describe('authApi', () => {
  it('resolves /me into the typed principal on the same origin', async () => {
    handler = (path) => {
      expect(path).toBe('/api/auth/me');
      return jsonResponse({
        session_id: 's-1',
        principal_id: 'p-1',
        audience: 'memory-atlas',
        request_id: 'r-1',
      });
    };

    await expect(authApi.me()).resolves.toEqual({
      sessionId: 's-1',
      principalId: 'p-1',
      audience: 'memory-atlas',
    });
    const init = fetchMock.mock.calls[0]?.[1];
    expect(init?.credentials).toBe('same-origin');
  });

  it('posts login credentials as JSON and maps the issued session', async () => {
    handler = (path, init) => {
      expect(path).toBe('/api/auth/login');
      expect(init?.method).toBe('POST');
      expect(init?.body).toBe(JSON.stringify({ email: 'a@b.test', password: 'secret' }));
      return jsonResponse({
        session_id: 's-2',
        expires_at: '2026-12-19T00:00:00Z',
        idle_expires_at: '2026-12-18T01:00:00Z',
        principal_id: 'p-2',
        audience: 'memory-atlas',
      });
    };

    await expect(authApi.login({ email: 'a@b.test', password: 'secret' })).resolves.toEqual({
      sessionId: 's-2',
      principalId: 'p-2',
      audience: 'memory-atlas',
      expiresAt: '2026-12-19T00:00:00Z',
      idleExpiresAt: '2026-12-18T01:00:00Z',
    });
  });

  it('reads the fresh CSRF cookie at logout time and accepts 204', async () => {
    document.cookie = 'ma_csrf=proof-rotated; path=/';
    handler = (path, init) => {
      expect(path).toBe('/api/auth/logout');
      expect(new Headers(init?.headers).get('x-csrf-token')).toBe('proof-rotated');
      return emptyResponse(204);
    };

    await expect(authApi.logout()).resolves.toBeUndefined();
    expect(currentCsrfToken()).toBe('proof-rotated');
  });

  it('reads the CSRF cookie again for every protected mutation', async () => {
    const seen: Array<string | null> = [];
    handler = (_path, init) => {
      seen.push(new Headers(init?.headers).get('x-csrf-token'));
      return emptyResponse(204);
    };

    document.cookie = 'ma_csrf=first; path=/';
    await authApi.logout();
    document.cookie = 'ma_csrf=second; path=/';
    await authApi.logout();

    expect(seen).toEqual(['first', 'second']);
  });

  it('maps 401, 403, 429 and 503 to honest kinds', async () => {
    handler = () => jsonResponse({ error: 'authentication_failed' }, 401);
    await expect(authApi.me()).rejects.toMatchObject({ kind: 'unauthorized' });

    handler = () => jsonResponse({ error: 'csrf_rejected' }, 403);
    await expect(authApi.logout()).rejects.toMatchObject({ kind: 'forbidden' });

    handler = () => jsonResponse({ error: 'rate_limited' }, 429, { 'retry-after': '7' });
    const limited = await authApi.login({ email: 'a@b.test', password: 'x' }).catch((error) => error);
    expect(limited).toBeInstanceOf(AuthApiError);
    expect((limited as AuthApiError).kind).toBe('rate_limited');
    expect((limited as AuthApiError).retryAfterSeconds).toBe(7);
    expect(describeAuthError(limited)).toContain('7 seconds');

    handler = () => jsonResponse({ error: 'temporarily_unavailable' }, 503);
    await expect(authApi.me()).rejects.toMatchObject({ kind: 'unavailable' });
  });

  it('reports a network failure without leaking the cause', async () => {
    handler = () => Promise.reject(new Error('socket closed'));
    const error = await authApi.me().catch((cause) => cause);
    expect(error).toBeInstanceOf(AuthApiError);
    expect((error as AuthApiError).kind).toBe('network');
    expect(describeAuthError(error)).toContain('Cannot reach the Memory Atlas server');
  });

  it('rejects a malformed success payload instead of trusting it', async () => {
    handler = () => jsonResponse({ session_id: '', principal_id: 'p', audience: 'a' });
    await expect(authApi.me()).rejects.toMatchObject({ code: 'invalid_session_id' });
  });

  const SESSION_ROW = {
    session_id: 'session-a',
    created_at: '2026-12-19T10:00:00Z',
    last_used_at: '2026-12-19T10:05:00Z',
    expires_at: '2026-12-26T10:00:00Z',
    idle_expires_at: '2026-12-19T11:00:00Z',
  };

  it('validates and maps the session list', async () => {
    handler = (path) => {
      expect(path).toBe('/api/auth/sessions');
      return jsonResponse([SESSION_ROW]);
    };

    await expect(authApi.sessions()).resolves.toEqual([
      {
        sessionId: 'session-a',
        createdAt: '2026-12-19T10:00:00Z',
        lastUsedAt: '2026-12-19T10:05:00Z',
        expiresAt: '2026-12-26T10:00:00Z',
        idleExpiresAt: '2026-12-19T11:00:00Z',
      },
    ]);
  });

  it('rejects malformed session lists instead of trusting them', async () => {
    const cases: unknown[] = [
      { not: 'an array' },
      [{ ...SESSION_ROW, session_id: '' }],
      [{ ...SESSION_ROW, expires_at: '2026-12-26 10:00:00' }],
      [{ ...SESSION_ROW, last_used_at: '2026-02-30T10:05:00Z' }],
      [SESSION_ROW, { ...SESSION_ROW }],
      [{ ...SESSION_ROW, created_at: undefined }],
    ];
    for (const body of cases) {
      handler = () => jsonResponse(body);
      await expect(authApi.sessions()).rejects.toBeInstanceOf(AuthApiError);
    }
  });

  it('revokes one session with a fresh CSRF proof and an encoded segment', async () => {
    document.cookie = 'ma_csrf=proof-revoke; path=/';
    handler = (path, init) => {
      expect(path).toBe('/api/auth/sessions/session%20a%20b');
      expect(init?.method).toBe('DELETE');
      expect(new Headers(init?.headers).get('x-csrf-token')).toBe('proof-revoke');
      return emptyResponse(204);
    };

    await expect(authApi.revokeSession('session a b')).resolves.toBeUndefined();
  });

  it('rejects an identifier that is not a safe path segment before any request', async () => {
    for (const unsafe of ['', '..', '../escape', 'a/b', 'a?b', 'a#b', 'a\\b', 'a'.repeat(129)]) {
      fetchMock.mockClear();
      await expect(authApi.revokeSession(unsafe)).rejects.toMatchObject({
        code: 'invalid_session_id',
      });
      expect(fetchMock).not.toHaveBeenCalled();
    }
  });
});
