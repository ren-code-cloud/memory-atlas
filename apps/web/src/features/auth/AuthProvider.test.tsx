import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import type { ReactNode } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { AuthGate } from './AuthGate';
import { AuthProvider, useAuth } from './AuthProvider';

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

const PRINCIPAL = {
  session_id: 's-1',
  principal_id: 'p-1',
  audience: 'memory-atlas',
  request_id: 'r-1',
};

const SESSION = {
  session_id: 's-2',
  expires_at: '2026-12-19T00:00:00Z',
  idle_expires_at: '2026-12-18T01:00:00Z',
  principal_id: 'p-2',
  audience: 'memory-atlas',
};

type Handler = (path: string) => Promise<unknown>;

let handler: Handler;

/** A reply the test resolves explicitly, to observe in-flight states. */
function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((settle) => {
    resolve = settle;
  });
  return { promise, resolve };
}

function mountUngated(node: ReactNode) {
  const client = new QueryClient({
    defaultOptions: { queries: { retry: false, refetchOnWindowFocus: false } },
  });
  render(
    <QueryClientProvider client={client}>
      <AuthProvider>{node}</AuthProvider>
    </QueryClientProvider>,
  );
  return client;
}

function mount(children: ReactNode = <div>private app</div>) {
  const client = new QueryClient({
    defaultOptions: { queries: { retry: false, refetchOnWindowFocus: false } },
  });
  render(
    <QueryClientProvider client={client}>
      <AuthProvider>
        <AuthGate>{children}</AuthGate>
      </AuthProvider>
    </QueryClientProvider>,
  );
  return client;
}

function SignOutProbe() {
  const { logout } = useAuth();
  return (
    <button
      type="button"
      onClick={() => {
        void logout();
      }}
    >
      sign out probe
    </button>
  );
}

/** Exposes the raw state machine and both transitions, outside the gate. */
function StatusProbe() {
  const { state, login, logout } = useAuth();
  return (
    <div>
      <span data-testid="status">{state.status}</span>
      <button
        type="button"
        onClick={() => void login({ email: 'a@b.test', password: 'x' })}
      >
        probe login
      </button>
      <button type="button" onClick={() => void logout()}>
        probe logout
      </button>
    </div>
  );
}

function RetryProbe() {
  const { retryBootstrap } = useAuth();
  return (
    <button type="button" onClick={retryBootstrap}>
      probe retry
    </button>
  );
}

async function submitLogin(email = 'a@b.test', password = 'secret') {
  await screen.findByRole('heading', { name: 'Sign in' });
  fireEvent.change(screen.getByLabelText('Email'), { target: { value: email } });
  fireEvent.change(screen.getByLabelText('Password'), { target: { value: password } });
  fireEvent.click(screen.getByRole('button', { name: 'Sign in' }));
}

beforeEach(() => {
  vi.stubGlobal(
    'fetch',
    vi.fn((input: RequestInfo | URL) => handler(String(input))) as unknown as typeof fetch,
  );
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

describe('AuthProvider and AuthGate', () => {
  it('restores an existing session on initialization', async () => {
    handler = (path) => (path === '/api/auth/me' ? jsonResponse(PRINCIPAL) : jsonResponse({}, 404));

    mount();

    expect(await screen.findByText('private app')).toBeTruthy();
    expect(screen.queryByRole('heading', { name: 'Sign in' })).toBeNull();
  });

  it('treats 401 on initialization as signed out, not as an error', async () => {
    handler = () => jsonResponse({ error: 'authentication_failed' }, 401);

    mount();

    expect(await screen.findByRole('heading', { name: 'Sign in' })).toBeTruthy();
    expect(screen.queryByText(/unexpected error/)).toBeNull();
  });

  it('surfaces a network failure during initialization', async () => {
    handler = () => Promise.reject(new Error('offline'));

    mount();

    expect(await screen.findByText(/Cannot reach the Memory Atlas server/)).toBeTruthy();
  });

  it('signs in, then clears user-specific caches', async () => {
    handler = (path) => {
      if (path === '/api/auth/me') return jsonResponse({ error: 'authentication_failed' }, 401);
      if (path === '/api/auth/login') return jsonResponse(SESSION);
      return jsonResponse({}, 404);
    };

    const client = mount();
    await screen.findByRole('heading', { name: 'Sign in' });
    client.setQueryData(['memories'], [{ id: 'stale-memory' }]);
    expect(client.getQueryCache().getAll()).toHaveLength(1);

    await submitLogin();

    expect(await screen.findByText('private app')).toBeTruthy();
    expect(client.getQueryCache().getAll()).toHaveLength(0);
  });

  it('signs out through the CSRF-protected endpoint and returns to login', async () => {
    handler = (path) => {
      if (path === '/api/auth/me') return jsonResponse(PRINCIPAL);
      if (path === '/api/auth/logout') return emptyResponse(204);
      return jsonResponse({}, 404);
    };

    mount(<SignOutProbe />);
    fireEvent.click(await screen.findByRole('button', { name: 'sign out probe' }));

    expect(await screen.findByRole('heading', { name: 'Sign in' })).toBeTruthy();
  });

  it('reports a rate-limited login attempt with its retry delay', async () => {
    handler = (path) => {
      if (path === '/api/auth/me') return jsonResponse({ error: 'authentication_failed' }, 401);
      if (path === '/api/auth/login') {
        return jsonResponse({ error: 'rate_limited' }, 429, { 'retry-after': '9' });
      }
      return jsonResponse({}, 404);
    };

    mount();
    await submitLogin();

    const alert = await screen.findByRole('alert');
    expect(alert.textContent).toContain('9 seconds');
  });

  it('conceals protected UI and clears caches as soon as logout begins', async () => {
    const logoutReply = deferred<unknown>();
    handler = (path) => {
      if (path === '/api/auth/me') return jsonResponse(PRINCIPAL);
      if (path === '/api/auth/logout') return logoutReply.promise;
      return jsonResponse({}, 404);
    };

    const client = mount(
      <>
        <div>private app</div>
        <SignOutProbe />
      </>,
    );
    await screen.findByText('private app');
    client.setQueryData(['memories'], [{ id: 'stale-memory' }]);

    fireEvent.click(screen.getByRole('button', { name: 'sign out probe' }));

    expect(await screen.findByText('Signing out…')).toBeTruthy();
    expect(screen.queryByText('private app')).toBeNull();
    expect(client.getQueryCache().getAll()).toHaveLength(0);

    await act(async () => {
      logoutReply.resolve(emptyResponse(204));
    });
    expect(await screen.findByRole('heading', { name: 'Sign in' })).toBeTruthy();
  });

  it('keeps the app concealed when logout fails and recovers on retry', async () => {
    let attempts = 0;
    handler = (path) => {
      if (path === '/api/auth/me') return jsonResponse(PRINCIPAL);
      if (path === '/api/auth/logout') {
        attempts += 1;
        return attempts === 1
          ? jsonResponse({ error: 'temporarily_unavailable' }, 503)
          : emptyResponse(204);
      }
      return jsonResponse({}, 404);
    };

    mount(
      <>
        <div>private app</div>
        <SignOutProbe />
      </>,
    );
    fireEvent.click(await screen.findByRole('button', { name: 'sign out probe' }));

    expect(
      await screen.findByRole('heading', { name: 'The server did not confirm sign out' }),
    ).toBeTruthy();
    expect(screen.queryByText('private app')).toBeNull();

    fireEvent.click(screen.getByRole('button', { name: 'Retry sign out' }));
    expect(await screen.findByRole('heading', { name: 'Sign in' })).toBeTruthy();
  });

  it('treats a 401 logout as an already expired session', async () => {
    handler = (path) => {
      if (path === '/api/auth/me') return jsonResponse(PRINCIPAL);
      if (path === '/api/auth/logout') {
        return jsonResponse({ error: 'authentication_failed' }, 401);
      }
      return jsonResponse({}, 404);
    };

    mount(<SignOutProbe />);
    fireEvent.click(await screen.findByRole('button', { name: 'sign out probe' }));

    expect(await screen.findByText('Your session expired. Sign in again.')).toBeTruthy();
  });

  it('discards a login reply that arrives after logout started', async () => {
    const loginReply = deferred<unknown>();
    handler = (path) => {
      if (path === '/api/auth/me') return jsonResponse({ error: 'authentication_failed' }, 401);
      if (path === '/api/auth/login') return loginReply.promise;
      if (path === '/api/auth/logout') return emptyResponse(204);
      return jsonResponse({}, 404);
    };

    mountUngated(<StatusProbe />);
    await screen.findByText('unauthenticated');

    fireEvent.click(screen.getByRole('button', { name: 'probe login' }));
    fireEvent.click(screen.getByRole('button', { name: 'probe logout' }));
    await act(async () => {
      loginReply.resolve({
        ok: true,
        status: 200,
        headers: new Headers(),
        json: () => Promise.resolve(SESSION),
      });
    });

    expect(screen.getByTestId('status').textContent).not.toBe('authenticated');
  });

  it('reports an expired session when restoration fails after a live session', async () => {
    let calls = 0;
    handler = (path) => {
      if (path === '/api/auth/me') {
        calls += 1;
        return calls === 1
          ? jsonResponse(PRINCIPAL)
          : jsonResponse({ error: 'authentication_failed' }, 401);
      }
      return jsonResponse({}, 404);
    };

    mount(
      <>
        <div>private app</div>
        <RetryProbe />
      </>,
    );
    await screen.findByText('private app');

    fireEvent.click(screen.getByRole('button', { name: 'probe retry' }));

    expect(await screen.findByText('Your session expired. Sign in again.')).toBeTruthy();
  });

  it('recovers from a /me outage through the retry control', async () => {
    let calls = 0;
    handler = (path) => {
      if (path === '/api/auth/me') {
        calls += 1;
        return calls === 1 ? Promise.reject(new Error('offline')) : jsonResponse(PRINCIPAL);
      }
      return jsonResponse({}, 404);
    };

    mount();
    expect(
      await screen.findByRole('heading', { name: 'Cannot reach Memory Atlas' }),
    ).toBeTruthy();

    fireEvent.click(screen.getByRole('button', { name: 'Try again' }));

    expect(await screen.findByText('private app')).toBeTruthy();
  });
});
