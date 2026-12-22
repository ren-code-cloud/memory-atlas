import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { AuthProvider } from './AuthProvider';
import { LoginScreen } from './LoginScreen';

function jsonResponse(body: unknown, status = 200, headers: Record<string, string> = {}) {
  return Promise.resolve({
    ok: status >= 200 && status < 300,
    status,
    headers: new Headers(headers),
    json: () => Promise.resolve(body),
  });
}

const SESSION = {
  session_id: 's-2',
  expires_at: '2026-12-19T00:00:00Z',
  idle_expires_at: '2026-12-18T01:00:00Z',
  principal_id: 'p-2',
  audience: 'memory-atlas',
};

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((settle) => {
    resolve = settle;
  });
  return { promise, resolve };
}

type Handler = (path: string) => Promise<unknown>;
let handler: Handler;

function mountLogin(notice: string | null = null) {
  const client = new QueryClient({
    defaultOptions: { queries: { retry: false, refetchOnWindowFocus: false } },
  });
  render(
    <QueryClientProvider client={client}>
      <AuthProvider>
        <LoginScreen notice={notice} />
      </AuthProvider>
    </QueryClientProvider>,
  );
  return client;
}

function fillCredentials() {
  fireEvent.change(screen.getByLabelText('Email'), { target: { value: 'a@b.test' } });
  fireEvent.change(screen.getByLabelText('Password'), { target: { value: 'secret' } });
}

beforeEach(() => {
  vi.stubGlobal(
    'fetch',
    vi.fn((input: RequestInfo | URL) => handler(String(input))) as unknown as typeof fetch,
  );
  handler = (path) =>
    path === '/api/auth/me'
      ? jsonResponse({ error: 'authentication_failed' }, 401)
      : jsonResponse({}, 404);
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

describe('LoginScreen', () => {
  it('toggles password visibility accessibly', async () => {
    mountLogin();
    const password = screen.getByLabelText('Password') as HTMLInputElement;
    expect(password.type).toBe('password');

    const reveal = screen.getByRole('button', { name: 'Show password' });
    expect(reveal.getAttribute('aria-pressed')).toBe('false');
    fireEvent.click(reveal);

    expect(password.type).toBe('text');
    const hide = screen.getByRole('button', { name: 'Hide password' });
    expect(hide.getAttribute('aria-pressed')).toBe('true');
    expect(hide.getAttribute('aria-controls')).toBe(password.id);

    fireEvent.click(hide);
    expect(password.type).toBe('password');
  });

  it('submits once for rapid click and Enter attempts', async () => {
    const loginReply = deferred<unknown>();
    let loginCalls = 0;
    handler = (path) => {
      if (path === '/api/auth/me') return jsonResponse({ error: 'authentication_failed' }, 401);
      if (path === '/api/auth/login') {
        loginCalls += 1;
        return loginReply.promise;
      }
      return jsonResponse({}, 404);
    };
    mountLogin();
    fillCredentials();

    const submit = screen.getByRole('button', { name: 'Sign in' });
    fireEvent.click(submit);
    fireEvent.click(submit);
    const form = submit.closest('form');
    if (!form) throw new Error('sign-in form');
    fireEvent.submit(form);

    expect(loginCalls).toBe(1);

    await act(async () => {
      loginReply.resolve({
        ok: true,
        status: 200,
        headers: new Headers(),
        json: () => Promise.resolve(SESSION),
      });
    });
  });

  it('counts down Retry-After and blocks submissions until it elapses', async () => {
    let loginCalls = 0;
    handler = (path) => {
      if (path === '/api/auth/me') return jsonResponse({ error: 'authentication_failed' }, 401);
      if (path === '/api/auth/login') {
        loginCalls += 1;
        return jsonResponse({ error: 'rate_limited' }, 429, { 'retry-after': '1' });
      }
      return jsonResponse({}, 404);
    };
    mountLogin();
    fillCredentials();

    fireEvent.click(screen.getByRole('button', { name: 'Sign in' }));

    expect(await screen.findByText(/You can try again in 1 seconds/i)).toBeTruthy();
    const submit = screen.getByRole('button', { name: 'Sign in' }) as HTMLButtonElement;
    expect(submit.disabled).toBe(true);

    // Enter during the delay is blocked too.
    const form = submit.closest('form');
    if (!form) throw new Error('sign-in form');
    fireEvent.submit(form);
    expect(loginCalls).toBe(1);

    await waitFor(() => expect((screen.getByRole('button', { name: 'Sign in' }) as HTMLButtonElement).disabled).toBe(false), { timeout: 3000 });
    expect(screen.queryByText(/You can try again in/i)).toBeNull();
  });
});
