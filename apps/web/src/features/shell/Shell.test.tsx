import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ThemeProvider } from '@/app/theme';
import { AuthGate, AuthProvider } from '@/features/auth';
import { Shell } from './Shell';

const PRINCIPAL = {
  session_id: 'session-0123456789abcdef',
  principal_id: 'principal-0123456789abcdef',
  audience: 'memory-atlas',
  request_id: 'r-1',
};

const SESSION_ROW = {
  session_id: PRINCIPAL.session_id,
  created_at: '2026-12-19T10:00:00Z',
  last_used_at: '2026-12-19T10:05:00Z',
  expires_at: '2026-12-26T10:00:00Z',
  idle_expires_at: '2026-12-19T11:00:00Z',
};

function jsonResponse(body: unknown, status = 200) {
  return Promise.resolve({
    ok: status >= 200 && status < 300,
    status,
    headers: new Headers(),
    json: () => Promise.resolve(body),
  });
}

type Handler = (path: string) => Promise<unknown>;
let handler: Handler;
let compact = false;
const fetchMock = vi.fn((input: RequestInfo | URL) => handler(String(input)));

/** jsdom has no matchMedia, so the hook's queries get a controllable stub. */
function installMatchMedia() {
  Object.defineProperty(window, 'matchMedia', {
    writable: true,
    configurable: true,
    value: vi.fn((query: string) => ({
      matches: query.includes('max-width: 1023px') ? compact : false,
      media: query,
      onchange: null,
      addEventListener: vi.fn(),
      removeEventListener: vi.fn(),
      addListener: vi.fn(),
      removeListener: vi.fn(),
      dispatchEvent: vi.fn(),
    })),
  });
}

/**
 * Node's experimental localStorage can shadow jsdom's, so the test installs a
 * real in-memory implementation instead of weakening the persistence claim.
 */
function installStorage() {
  const store = new Map<string, string>();
  Object.defineProperty(window, 'localStorage', {
    configurable: true,
    writable: true,
    value: {
      getItem: (key: string) => store.get(key) ?? null,
      setItem: (key: string, value: string) => {
        store.set(key, value);
      },
      removeItem: (key: string) => {
        store.delete(key);
      },
      clear: () => store.clear(),
      key: (index: number) => Array.from(store.keys())[index] ?? null,
      get length() {
        return store.size;
      },
    },
  });
}

function mountShell() {
  const client = new QueryClient({
    defaultOptions: { queries: { retry: false, refetchOnWindowFocus: false } },
  });
  render(
    <QueryClientProvider client={client}>
      <ThemeProvider>
        <AuthProvider>
          <AuthGate>
            <Shell />
          </AuthGate>
        </AuthProvider>
      </ThemeProvider>
    </QueryClientProvider>,
  );
  return client;
}

beforeEach(() => {
  compact = false;
  window.location.hash = '';
  document.documentElement.dataset.theme = 'dark';
  installStorage();
  installMatchMedia();
  handler = () => jsonResponse({ error: 'authentication_failed' }, 401);
  fetchMock.mockClear();
  vi.stubGlobal('fetch', fetchMock as unknown as typeof fetch);
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

describe('authenticated application shell', () => {
  it('renders the overview for an authenticated principal with honest data', async () => {
    handler = (path) =>
      path === '/api/auth/me' ? jsonResponse(PRINCIPAL) : jsonResponse({}, 404);

    mountShell();

    expect(
      await screen.findByRole('heading', { name: 'Welcome to Memory Atlas' }),
    ).toBeTruthy();
    expect(screen.getByRole('navigation', { name: 'Workspace' })).toBeTruthy();
    expect(
      screen.getByRole('link', { name: 'Overview' }).getAttribute('aria-current'),
    ).toBe('page');
    expect(screen.getByText(/Nothing to show yet/)).toBeTruthy();
    // No fabricated analytics or repository status.
    expect(screen.queryByText(/repository status/i)).toBeNull();
    expect(screen.queryByText(/recent activity/i)).toBeNull();
  });

  it('keeps the shell behind the gate for an unauthenticated visitor', async () => {
    mountShell();

    expect(await screen.findByRole('heading', { name: 'Sign in' })).toBeTruthy();
    expect(screen.queryByRole('navigation', { name: 'Workspace' })).toBeNull();
    expect(screen.queryByText('Welcome to Memory Atlas')).toBeNull();
  });

  it('navigates between overview and account and keeps the location in the hash', async () => {
    handler = (path) =>
      path === '/api/auth/me' ? jsonResponse(PRINCIPAL) : jsonResponse({}, 404);
    mountShell();
    await screen.findByRole('heading', { name: 'Welcome to Memory Atlas' });

    fireEvent.click(screen.getByRole('link', { name: 'Account' }));
    expect(await screen.findByRole('heading', { name: 'Your account' })).toBeTruthy();
    expect(window.location.hash).toBe('#/account');

    fireEvent.click(screen.getByRole('link', { name: 'Overview' }));
    expect(
      await screen.findByRole('heading', { name: 'Welcome to Memory Atlas' }),
    ).toBeTruthy();
    expect(window.location.hash).toBe('#/overview');
  });

  it('keeps unavailable destinations disabled and request-free', async () => {
    handler = (path) =>
      path === '/api/auth/me' ? jsonResponse(PRINCIPAL) : jsonResponse({}, 404);
    mountShell();
    await screen.findByRole('heading', { name: 'Welcome to Memory Atlas' });
    const callsBefore = fetchMock.mock.calls.length;

    const memories = screen.getByRole('button', { name: /Memories/ });
    expect(memories.getAttribute('aria-disabled')).toBe('true');
    const reasonId = memories.getAttribute('aria-describedby');
    expect(reasonId).toBeTruthy();
    expect(document.getElementById(reasonId as string)?.textContent).toContain(
      'not available',
    );

    fireEvent.click(memories);
    expect(fetchMock.mock.calls.length).toBe(callsBefore);
  });

  it('switches and persists the theme through the existing provider', async () => {
    handler = (path) =>
      path === '/api/auth/me' ? jsonResponse(PRINCIPAL) : jsonResponse({}, 404);
    mountShell();
    await screen.findByRole('heading', { name: 'Welcome to Memory Atlas' });
    expect(document.documentElement.dataset.theme).toBe('dark');

    fireEvent.click(screen.getByRole('button', { name: 'Switch to light theme' }));

    expect(document.documentElement.dataset.theme).toBe('light');
    expect(window.localStorage.getItem('memory-atlas-theme')).toBe('light');
    expect(screen.getByRole('button', { name: 'Switch to dark theme' })).toBeTruthy();
  });

  it('opens the mobile drawer, traps the page, closes on Escape and returns focus', async () => {
    compact = true;
    handler = (path) =>
      path === '/api/auth/me' ? jsonResponse(PRINCIPAL) : jsonResponse({}, 404);
    mountShell();
    await screen.findByRole('heading', { name: 'Welcome to Memory Atlas' });

    const menu = screen.getByRole('button', { name: 'Open navigation' });
    expect(menu.getAttribute('aria-expanded')).toBe('false');
    fireEvent.click(menu);

    const drawer = document.getElementById('app-sidebar');
    expect(drawer?.getAttribute('data-open')).toBe('true');
    expect(drawer?.getAttribute('role')).toBe('dialog');
    expect(drawer?.getAttribute('aria-modal')).toBe('true');
    const close = screen.getByRole('button', { name: 'Close navigation' });
    expect(document.activeElement).toBe(close);

    fireEvent.keyDown(close, { key: 'Escape' });

    expect(drawer?.getAttribute('data-open')).toBe('false');
    expect(document.activeElement).toBe(menu);
  });

  it('reveals a full identifier on request in the account view', async () => {
    handler = (path) =>
      path === '/api/auth/me' ? jsonResponse(PRINCIPAL) : jsonResponse({}, 404);
    mountShell();
    await screen.findByRole('heading', { name: 'Welcome to Memory Atlas' });
    fireEvent.click(screen.getByRole('link', { name: 'Account' }));
    await screen.findByRole('heading', { name: 'Your account' });

    const toggle = screen.getByRole('button', { name: 'Show full principal identifier' });
    expect(toggle.getAttribute('aria-expanded')).toBe('false');
    fireEvent.click(toggle);

    expect(toggle.getAttribute('aria-expanded')).toBe('true');
    expect(screen.getByText(PRINCIPAL.principal_id)).toBeTruthy();
  });

  it('opens the sessions manager from the account navigation', async () => {
    handler = (path) => {
      if (path === '/api/auth/me') return jsonResponse(PRINCIPAL);
      if (path === '/api/auth/sessions') return jsonResponse([SESSION_ROW]);
      return jsonResponse({}, 404);
    };
    mountShell();
    await screen.findByRole('heading', { name: 'Welcome to Memory Atlas' });

    fireEvent.click(screen.getByRole('link', { name: 'Sessions' }));

    expect(await screen.findByRole('heading', { name: 'Active sessions' })).toBeTruthy();
    expect(window.location.hash).toBe('#/sessions');
  });
});
