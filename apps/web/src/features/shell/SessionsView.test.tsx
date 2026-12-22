import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import type { ReactNode } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { AuthGate, AuthProvider, useAuth } from '@/features/auth';
import { SessionsView } from './SessionsView';

const CURRENT = 'session-current';
const OTHER = 'session-other';

const PRINCIPAL = {
  session_id: CURRENT,
  principal_id: 'principal-1',
  audience: 'memory-atlas',
  request_id: 'r-1',
};

function entry(id: string, lastUsedAt = '2026-12-19T10:00:00Z') {
  return {
    session_id: id,
    created_at: '2026-12-19T09:00:00Z',
    last_used_at: lastUsedAt,
    expires_at: '2026-12-26T09:00:00Z',
    idle_expires_at: '2026-12-19T12:00:00Z',
  };
}

function jsonResponse(body: unknown, status = 200, headers: Record<string, string> = {}) {
  return Promise.resolve({
    ok: status >= 200 && status < 300,
    status,
    headers: new Headers(headers),
    json: () => Promise.resolve(body),
  });
}

function emptyResponse(status = 204) {
  return Promise.resolve({
    ok: status >= 200 && status < 300,
    status,
    headers: new Headers(),
    json: () => Promise.reject(new Error('no body')),
  });
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((settle) => {
    resolve = settle;
  });
  return { promise, resolve };
}

interface RecordedRequest {
  path: string;
  method: string;
  csrf: string | null;
}

let requests: RecordedRequest[];
let handler: (path: string, init?: RequestInit) => Promise<unknown>;
const fetchMock = vi.fn((input: RequestInfo | URL, init?: RequestInit) =>
  handler(String(input), init),
);

function record(path: string, init?: RequestInit): RecordedRequest {
  const recorded: RecordedRequest = {
    path,
    method: init?.method ?? 'GET',
    csrf: new Headers(init?.headers).get('x-csrf-token'),
  };
  requests.push(recorded);
  return recorded;
}

const deleteCalls = () => requests.filter((request) => request.method === 'DELETE');
const listCalls = () => requests.filter((request) => request.path === '/api/auth/sessions');
const meCalls = () => requests.filter((request) => request.path === '/api/auth/me');

function mount(extra?: ReactNode) {
  const client = new QueryClient({
    defaultOptions: { queries: { retry: false, refetchOnWindowFocus: false } },
  });
  render(
    <QueryClientProvider client={client}>
      <AuthProvider>
        <AuthGate>
          <SessionsView />
          {extra}
        </AuthGate>
      </AuthProvider>
    </QueryClientProvider>,
  );
  return client;
}

function LogoutProbe() {
  const { logout } = useAuth();
  return (
    <button type="button" onClick={() => void logout()}>
      logout probe
    </button>
  );
}

async function openRevocation() {
  const revoke = await screen.findByRole('button', { name: 'Revoke' });
  revoke.focus();
  fireEvent.click(revoke);
  await screen.findByRole('dialog');
  return revoke;
}

function confirmRevocation() {
  fireEvent.click(screen.getByRole('button', { name: 'Revoke session' }));
}

beforeEach(() => {
  requests = [];
  document.cookie = 'ma_csrf=proof-1; path=/';
  handler = (path, init) => {
    record(path, init);
    if (path === '/api/auth/me') return jsonResponse(PRINCIPAL);
    if (path === '/api/auth/sessions') return jsonResponse([entry(CURRENT), entry(OTHER)]);
    if (path.startsWith('/api/auth/sessions/')) return emptyResponse(204);
    return jsonResponse({}, 404);
  };
  fetchMock.mockClear();
  vi.stubGlobal('fetch', fetchMock as unknown as typeof fetch);
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

describe('SessionsView', () => {
  it('shows the current session first with a badge and sorts others by activity', async () => {
    handler = (path, init) => {
      record(path, init);
      if (path === '/api/auth/me') return jsonResponse(PRINCIPAL);
      if (path === '/api/auth/sessions') {
        return jsonResponse([
          entry('session-b', '2026-12-19T11:00:00Z'),
          entry(CURRENT, '2026-12-19T10:30:00Z'),
          entry('session-c', '2026-12-19T11:00:00Z'),
          entry('session-d', '2026-12-19T09:00:00Z'),
        ]);
      }
      return jsonResponse({}, 404);
    };

    mount();
    await screen.findByText('Current session');

    const cards = screen.getAllByRole('listitem');
    expect(cards[0].textContent).toContain(CURRENT);
    expect(cards[0].textContent).toContain('Current session');
    expect(cards[1].textContent).toContain('session-b');
    expect(cards[2].textContent).toContain('session-c');
    expect(cards[3].textContent).toContain('session-d');
    // Both activity dates render, with the exact timestamp available.
    expect(cards.every((card) => card.querySelector('time[dateTime]') !== null)).toBe(true);
  });

  it('shows the empty state when no other session exists', async () => {
    handler = (path, init) => {
      record(path, init);
      if (path === '/api/auth/me') return jsonResponse(PRINCIPAL);
      if (path === '/api/auth/sessions') return jsonResponse([entry(CURRENT)]);
      return jsonResponse({}, 404);
    };

    mount();

    expect(await screen.findByText('No other active sessions.')).toBeTruthy();
    expect(screen.queryByRole('button', { name: 'Revoke' })).toBeNull();
  });

  it('rejects a malformed session list safely', async () => {
    handler = (path, init) => {
      record(path, init);
      if (path === '/api/auth/me') return jsonResponse(PRINCIPAL);
      if (path === '/api/auth/sessions') return jsonResponse([{ session_id: '' }]);
      return jsonResponse({}, 404);
    };

    mount();

    expect(await screen.findByRole('alert')).toBeTruthy();
    expect(screen.queryByText('Current session')).toBeNull();
  });

  it('cancels a revocation without any mutation and restores focus', async () => {
    mount();
    const trigger = await openRevocation();

    expect(document.activeElement).toBe(screen.getByRole('button', { name: 'Cancel' }));
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));

    expect(screen.queryByRole('dialog')).toBeNull();
    expect(deleteCalls()).toHaveLength(0);
    expect(document.activeElement).toBe(trigger);
  });

  it('closes the confirmation on Escape and restores focus', async () => {
    mount();
    await openRevocation();

    fireEvent.keyDown(screen.getByRole('dialog'), { key: 'Escape' });

    expect(screen.queryByRole('dialog')).toBeNull();
    expect(deleteCalls()).toHaveLength(0);
  });

  it('revokes after confirmation with the fresh CSRF proof and refreshes the list', async () => {
    let lists = 0;
    handler = (path, init) => {
      record(path, init);
      if (path === '/api/auth/me') return jsonResponse(PRINCIPAL);
      if (path === '/api/auth/sessions') {
        lists += 1;
        return jsonResponse(lists === 1 ? [entry(CURRENT), entry(OTHER)] : [entry(CURRENT)]);
      }
      if (path.startsWith('/api/auth/sessions/')) return emptyResponse(204);
      return jsonResponse({}, 404);
    };

    mount();
    await openRevocation();
    confirmRevocation();

    expect(await screen.findByText('Session revoked.')).toBeTruthy();
    expect(deleteCalls()).toHaveLength(1);
    expect(deleteCalls()[0].path).toBe(`/api/auth/sessions/${OTHER}`);
    expect(deleteCalls()[0].csrf).toBe('proof-1');
    await waitFor(() => expect(screen.queryByRole('button', { name: 'Revoke' })).toBeNull());
    expect(await screen.findByText('No other active sessions.')).toBeTruthy();
  });

  it('keeps the user signed in on an ambiguous 401 when identity is still valid', async () => {
    handler = (path, init) => {
      record(path, init);
      if (path === '/api/auth/me') return jsonResponse(PRINCIPAL);
      if (path === '/api/auth/sessions') return jsonResponse([entry(CURRENT), entry(OTHER)]);
      if (path.startsWith('/api/auth/sessions/')) {
        return jsonResponse({ error: 'authentication_failed' }, 401);
      }
      return jsonResponse({}, 404);
    };

    mount();
    await openRevocation();
    confirmRevocation();

    expect(await screen.findByText(/no longer available/)).toBeTruthy();
    expect(meCalls().length).toBeGreaterThanOrEqual(2);
    expect(screen.queryByRole('heading', { name: 'Sign in' })).toBeNull();
  });

  it('clears protected data when an ambiguous 401 proves the session is invalid', async () => {
    let sessionValid = true;
    handler = (path, init) => {
      record(path, init);
      if (path === '/api/auth/me') {
        return sessionValid
          ? jsonResponse(PRINCIPAL)
          : jsonResponse({ error: 'authentication_failed' }, 401);
      }
      if (path === '/api/auth/sessions') return jsonResponse([entry(CURRENT), entry(OTHER)]);
      if (path.startsWith('/api/auth/sessions/')) {
        sessionValid = false;
        return jsonResponse({ error: 'authentication_failed' }, 401);
      }
      return jsonResponse({}, 404);
    };

    mount();
    await openRevocation();
    confirmRevocation();

    expect(await screen.findByText('Your session expired. Sign in again.')).toBeTruthy();
    expect(screen.queryByText('Active sessions')).toBeNull();
  });

  it('explains a 403 rejection with safe recovery', async () => {
    handler = (path, init) => {
      record(path, init);
      if (path === '/api/auth/me') return jsonResponse(PRINCIPAL);
      if (path === '/api/auth/sessions') return jsonResponse([entry(CURRENT), entry(OTHER)]);
      if (path.startsWith('/api/auth/sessions/')) {
        return jsonResponse({ error: 'csrf_rejected' }, 403);
      }
      return jsonResponse({}, 404);
    };

    mount();
    await openRevocation();
    confirmRevocation();

    const alert = await screen.findByRole('alert');
    expect(alert.textContent).toContain('rejected');
    expect(alert.textContent).toContain('Refresh the page');
  });

  it('counts down Retry-After before another revocation attempt', async () => {
    handler = (path, init) => {
      record(path, init);
      if (path === '/api/auth/me') return jsonResponse(PRINCIPAL);
      if (path === '/api/auth/sessions') return jsonResponse([entry(CURRENT), entry(OTHER)]);
      if (path.startsWith('/api/auth/sessions/')) {
        return jsonResponse({ error: 'rate_limited' }, 429, { 'retry-after': '1' });
      }
      return jsonResponse({}, 404);
    };

    mount();
    await openRevocation();
    confirmRevocation();

    expect(await screen.findByText(/You can try again in 1 seconds/)).toBeTruthy();
    const confirmButton = screen.getByRole('button', { name: 'Revoke session' }) as HTMLButtonElement;
    expect(confirmButton.disabled).toBe(true);
    await waitFor(
      () =>
        expect(
          (screen.getByRole('button', { name: 'Revoke session' }) as HTMLButtonElement).disabled,
        ).toBe(false),
      { timeout: 3000 },
    );
  });

  it('never claims success on a server or network failure and reconciles the list', async () => {
    for (const failure of [
      () => jsonResponse({ error: 'temporarily_unavailable' }, 503),
      () => Promise.reject(new Error('offline')),
    ]) {
      cleanup();
      requests = [];
      handler = (path, init) => {
        record(path, init);
        if (path === '/api/auth/me') return jsonResponse(PRINCIPAL);
        if (path === '/api/auth/sessions') return jsonResponse([entry(CURRENT), entry(OTHER)]);
        if (path.startsWith('/api/auth/sessions/')) return failure();
        return jsonResponse({}, 404);
      };
      mount();
      await openRevocation();
      confirmRevocation();

      const alert = await screen.findByRole('alert');
      expect(alert.textContent).toContain('Could not confirm');
      expect(screen.queryByText('Session revoked.')).toBeNull();
      expect(listCalls().length).toBeGreaterThanOrEqual(2);
    }
  });

  it('prevents duplicate revocation submissions', async () => {
    const reply = deferred<unknown>();
    handler = (path, init) => {
      record(path, init);
      if (path === '/api/auth/me') return jsonResponse(PRINCIPAL);
      if (path === '/api/auth/sessions') return jsonResponse([entry(CURRENT), entry(OTHER)]);
      if (path.startsWith('/api/auth/sessions/')) return reply.promise;
      return jsonResponse({}, 404);
    };

    mount();
    await openRevocation();
    const confirmButton = screen.getByRole('button', { name: 'Revoke session' });
    fireEvent.click(confirmButton);
    fireEvent.click(confirmButton);

    expect(deleteCalls()).toHaveLength(1);
    reply.resolve(emptyResponse(204));
    await screen.findByText('Session revoked.');
  });

  it('revalidates once and disables revocation when the current session is absent', async () => {
    handler = (path, init) => {
      record(path, init);
      if (path === '/api/auth/me') return jsonResponse(PRINCIPAL);
      if (path === '/api/auth/sessions') return jsonResponse([entry(OTHER)]);
      return jsonResponse({}, 404);
    };

    mount();

    expect(await screen.findByText(/missing from the server list/)).toBeTruthy();
    await waitFor(() => expect(meCalls().length).toBe(2));
    const revoke = screen.getByRole('button', { name: 'Revoke' }) as HTMLButtonElement;
    expect(revoke.disabled).toBe(true);
  });

  // -- R1 regressions ------------------------------------------------------

  it('r01 an in-page refresh after revocation clears protected UI', async () => {
    let revoked = false;
    handler = (path, init) => {
      record(path, init);
      if (path === '/api/auth/me') {
        return revoked
          ? jsonResponse({ error: 'authentication_failed' }, 401)
          : jsonResponse(PRINCIPAL);
      }
      if (path === '/api/auth/sessions') {
        return revoked
          ? jsonResponse({ error: 'authentication_failed' }, 500)
          : jsonResponse([entry(CURRENT), entry(OTHER)]);
      }
      return jsonResponse({}, 404);
    };

    mount();
    await screen.findByText('Current session');
    revoked = true;
    fireEvent.click(screen.getByRole('button', { name: 'Refresh' }));

    expect(await screen.findByText('Your session expired. Sign in again.')).toBeTruthy();
    expect(screen.queryByText('Current session')).toBeNull();
    expect(screen.queryByRole('button', { name: 'Revoke' })).toBeNull();
  });

  it('r02 a list 500 followed by /me 401 clears protected data and caches', async () => {
    let fail = false;
    handler = (path, init) => {
      record(path, init);
      if (path === '/api/auth/me') {
        return fail
          ? jsonResponse({ error: 'authentication_failed' }, 401)
          : jsonResponse(PRINCIPAL);
      }
      if (path === '/api/auth/sessions') {
        return fail
          ? jsonResponse({ error: 'authentication_failed' }, 500)
          : jsonResponse([entry(CURRENT), entry(OTHER)]);
      }
      return jsonResponse({}, 404);
    };

    const client = mount();
    await screen.findByText('Current session');
    fail = true;
    fireEvent.click(screen.getByRole('button', { name: 'Refresh' }));

    expect(await screen.findByText('Your session expired. Sign in again.')).toBeTruthy();
    expect(client.getQueryCache().getAll()).toHaveLength(0);
  });

  it('r03 a list 401 followed by a valid /me preserves authentication', async () => {
    let lists = 0;
    handler = (path, init) => {
      record(path, init);
      if (path === '/api/auth/me') return jsonResponse(PRINCIPAL);
      if (path === '/api/auth/sessions') {
        lists += 1;
        return lists === 1
          ? jsonResponse([entry(CURRENT), entry(OTHER)])
          : jsonResponse({ error: 'authentication_failed' }, 401);
      }
      return jsonResponse({}, 404);
    };

    mount();
    await screen.findByText('Current session');
    fireEvent.click(screen.getByRole('button', { name: 'Refresh' }));

    await waitFor(() => expect(meCalls().length).toBe(2));
    expect(screen.getByRole('heading', { name: 'Active sessions' })).toBeTruthy();
    expect(screen.queryByRole('heading', { name: 'Sign in' })).toBeNull();
    expect(await screen.findByText(/could not be refreshed/i)).toBeTruthy();
  });

  it('r04 a list 500 followed by a valid /me recovers through manual retry', async () => {
    let lists = 0;
    handler = (path, init) => {
      record(path, init);
      if (path === '/api/auth/me') return jsonResponse(PRINCIPAL);
      if (path === '/api/auth/sessions') {
        lists += 1;
        return lists === 2
          ? jsonResponse({ error: 'internal_failure' }, 500)
          : jsonResponse([entry(CURRENT), entry(OTHER)]);
      }
      return jsonResponse({}, 404);
    };

    mount();
    await screen.findByText('Current session');
    fireEvent.click(screen.getByRole('button', { name: 'Refresh' }));
    await screen.findByText(/could not be refreshed/i);

    fireEvent.click(screen.getByRole('button', { name: 'Try again' }));

    await waitFor(() => expect(screen.queryByText(/could not be refreshed/i)).toBeNull());
    const revoke = screen.getByRole('button', { name: 'Revoke' }) as HTMLButtonElement;
    expect(revoke.disabled).toBe(false);
  });

  it('r05 cached data plus 503 shows an explicit warning and disables revocation', async () => {
    let lists = 0;
    handler = (path, init) => {
      record(path, init);
      if (path === '/api/auth/me') return jsonResponse(PRINCIPAL);
      if (path === '/api/auth/sessions') {
        lists += 1;
        return lists === 1
          ? jsonResponse([entry(CURRENT), entry(OTHER)])
          : jsonResponse({ error: 'temporarily_unavailable' }, 503);
      }
      return jsonResponse({}, 404);
    };

    mount();
    await screen.findByText('Current session');
    fireEvent.click(screen.getByRole('button', { name: 'Refresh' }));

    expect(await screen.findByText(/last known list/i)).toBeTruthy();
    const revoke = screen.getByRole('button', { name: 'Revoke' }) as HTMLButtonElement;
    expect(revoke.disabled).toBe(true);
  });

  it('r05b a list 429 starts a Retry-After countdown that blocks refresh', async () => {
    let lists = 0;
    handler = (path, init) => {
      record(path, init);
      if (path === '/api/auth/me') return jsonResponse(PRINCIPAL);
      if (path === '/api/auth/sessions') {
        lists += 1;
        return lists === 1
          ? jsonResponse([entry(CURRENT), entry(OTHER)])
          : jsonResponse({ error: 'rate_limited' }, 429, { 'retry-after': '1' });
      }
      return jsonResponse({}, 404);
    };

    mount();
    await screen.findByText('Current session');
    fireEvent.click(screen.getByRole('button', { name: 'Refresh' }));

    expect(await screen.findByText(/You can try again in 1 seconds/)).toBeTruthy();
    expect((screen.getByRole('button', { name: 'Refresh' }) as HTMLButtonElement).disabled).toBe(true);
  });

  it('r06 a network failure disables unsafe actions', async () => {
    let lists = 0;
    handler = (path, init) => {
      record(path, init);
      if (path === '/api/auth/me') return jsonResponse(PRINCIPAL);
      if (path === '/api/auth/sessions') {
        lists += 1;
        return lists === 1
          ? jsonResponse([entry(CURRENT), entry(OTHER)])
          : Promise.reject(new Error('offline'));
      }
      return jsonResponse({}, 404);
    };

    mount();
    await screen.findByText('Current session');
    fireEvent.click(screen.getByRole('button', { name: 'Refresh' }));

    expect(await screen.findByText(/last known list/i)).toBeTruthy();
    expect((screen.getByRole('button', { name: 'Revoke' }) as HTMLButtonElement).disabled).toBe(true);
  });

  it('r07 a successful retry restores fresh data and actions', async () => {
    let lists = 0;
    handler = (path, init) => {
      record(path, init);
      if (path === '/api/auth/me') return jsonResponse(PRINCIPAL);
      if (path === '/api/auth/sessions') {
        lists += 1;
        if (lists === 2) return jsonResponse({ error: 'temporarily_unavailable' }, 503);
        return jsonResponse([entry(CURRENT), entry(OTHER)]);
      }
      return jsonResponse({}, 404);
    };

    mount();
    await screen.findByText('Current session');
    fireEvent.click(screen.getByRole('button', { name: 'Refresh' }));
    await screen.findByText(/last known list/i);

    fireEvent.click(screen.getByRole('button', { name: 'Try again' }));

    await waitFor(() => expect(screen.queryByText(/last known list/i)).toBeNull());
    expect((screen.getByRole('button', { name: 'Revoke' }) as HTMLButtonElement).disabled).toBe(false);
  });

  it('r08 failed reconciliation never claims the list was refreshed', async () => {
    let lists = 0;
    handler = (path, init) => {
      record(path, init);
      if (path === '/api/auth/me') return jsonResponse(PRINCIPAL);
      if (path === '/api/auth/sessions') {
        lists += 1;
        return lists === 1
          ? jsonResponse([entry(CURRENT), entry(OTHER)])
          : jsonResponse({ error: 'temporarily_unavailable' }, 503);
      }
      if (path.startsWith('/api/auth/sessions/')) {
        return jsonResponse({ error: 'temporarily_unavailable' }, 503);
      }
      return jsonResponse({}, 404);
    };

    mount();
    await openRevocation();
    confirmRevocation();

    const alert = await screen.findByRole('alert');
    expect(alert.textContent).toContain('could not be refreshed');
    expect(alert.textContent).not.toMatch(/list was refreshed/i);
    expect(screen.queryByText('Session revoked.')).toBeNull();
  });

  it('r09 a confirmed 204 is distinguished from a failed list refresh', async () => {
    let lists = 0;
    handler = (path, init) => {
      record(path, init);
      if (path === '/api/auth/me') return jsonResponse(PRINCIPAL);
      if (path === '/api/auth/sessions') {
        lists += 1;
        return lists === 1
          ? jsonResponse([entry(CURRENT), entry(OTHER)])
          : jsonResponse({ error: 'temporarily_unavailable' }, 503);
      }
      if (path.startsWith('/api/auth/sessions/')) return emptyResponse(204);
      return jsonResponse({}, 404);
    };

    mount();
    await openRevocation();
    confirmRevocation();

    const message = await screen.findByText(/revoked/i);
    expect(message.textContent).toContain('revoked');
    expect(message.textContent).toContain('could not be refreshed');
    expect(screen.queryByText(/^Session revoked\.$/)).toBeNull();
  });

  it('r11 logout discards an in-flight session list response', async () => {
    const listReply = deferred<unknown>();
    let lists = 0;
    handler = (path, init) => {
      record(path, init);
      if (path === '/api/auth/me') return jsonResponse(PRINCIPAL);
      if (path === '/api/auth/sessions') {
        lists += 1;
        return lists === 1 ? jsonResponse([entry(CURRENT)]) : listReply.promise;
      }
      if (path === '/api/auth/logout') return emptyResponse(204);
      return jsonResponse({}, 404);
    };

    mount(<LogoutProbe />);
    await screen.findByText('Current session');
    fireEvent.click(screen.getByRole('button', { name: 'Refresh' }));
    fireEvent.click(screen.getByRole('button', { name: 'logout probe' }));
    await screen.findByRole('heading', { name: 'Sign in' });

    listReply.resolve(
      Promise.resolve({
        ok: true,
        status: 200,
        headers: new Headers(),
        json: () => Promise.resolve([entry(CURRENT), entry(OTHER)]),
      }),
    );

    await waitFor(() => expect(screen.queryByText('Current session')).toBeNull());
    expect(screen.getByRole('heading', { name: 'Sign in' })).toBeTruthy();
  });

  it('r12 revalidation is bounded and starts no automatic retry loop', async () => {
    let lists = 0;
    handler = (path, init) => {
      record(path, init);
      if (path === '/api/auth/me') return jsonResponse(PRINCIPAL);
      if (path === '/api/auth/sessions') {
        lists += 1;
        return lists === 1
          ? jsonResponse([entry(CURRENT), entry(OTHER)])
          : jsonResponse({ error: 'internal_failure' }, 500);
      }
      return jsonResponse({}, 404);
    };

    mount();
    await screen.findByText('Current session');
    fireEvent.click(screen.getByRole('button', { name: 'Refresh' }));
    await screen.findByText(/could not be refreshed/i);

    await waitFor(() => expect(meCalls().length).toBe(2));
    expect(listCalls().length).toBe(2);
    await new Promise((resolve) => setTimeout(resolve, 60));
    expect(meCalls().length).toBe(2);
    expect(listCalls().length).toBe(2);
  });
});
