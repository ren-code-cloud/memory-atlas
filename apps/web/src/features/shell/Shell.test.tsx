import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ThemeProvider } from '@/app/theme';
import { AuthGate, AuthProvider } from '@/features/auth';
import { PAGE_HELP } from './pageHelp';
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
  it('opens the chosen overview proposal without putting its token in the URL', async () => {
    handler = (path) => {
      if (path === '/api/auth/me') return jsonResponse(PRINCIPAL);
      if (path === '/api/v1/repository') return jsonResponse({ status: 'ready' });
      if (path === '/api/v1/agent-proposals') {
        const items = ['First draft', 'Another draft'].map((title, i) => ({
          token: 'demo-' + i, title, status: 'pending', createdAt: '2026-12-10T10:00:00Z',
          projectId: 'demo', sourcePlatform: 'test', integrationId: 'test-id',
          knowledgeType: 'decision', importance: 'medium', tags: [], summary: title, content: title,
        }));
        return jsonResponse({ pendingCount: items.length, items });
      }
      return jsonResponse({ items: [], integrity: true });
    };
    mountShell();
    fireEvent.click(await screen.findByRole('button', { name: /Another draft/ }));
    expect(await screen.findByRole('heading', { name: 'Another draft' })).toBeTruthy();
    expect(window.location.hash).toBe('#/proposals');
    expect(screen.queryByRole('dialog')).toBeNull();
  });

  it('renders the overview for an authenticated principal with honest data', async () => {
    handler = (path) => {
      if (path === '/api/auth/me') return jsonResponse(PRINCIPAL);
      if (path === '/api/v1/repository') return jsonResponse({ status: 'not_provisioned' });
      return jsonResponse({}, 404);
    };

    mountShell();

    expect(
      await screen.findByRole('heading', { name: 'Overview', level: 1 }),
    ).toBeTruthy();
    expect(
      await screen.findByRole('heading', { name: 'Personal repository', level: 2 }),
    ).toBeTruthy();
    expect(screen.getByRole('navigation', { name: 'Workspace' })).toBeTruthy();
    expect(
      screen.getByRole('link', { name: 'Overview' }).getAttribute('aria-current'),
    ).toBe('page');
    expect(await screen.findByTestId('repository-status')).toHaveProperty(
      'textContent',
      'not provisioned',
    );
    // Provisioning is explicit, never automatic.
    expect(screen.getByRole('button', { name: 'Create my repository' })).toBeTruthy();
    // No fabricated analytics or memory counts before the repository exists.
    expect(screen.queryByText('Active memories')).toBeNull();
    expect(screen.queryByText(/recent activity/i)).toBeNull();
  });

  it('keeps the shell behind the gate for an unauthenticated visitor', async () => {
    mountShell();

    expect(await screen.findByRole('heading', { name: 'Sign in' })).toBeTruthy();
    expect(screen.queryByRole('navigation', { name: 'Workspace' })).toBeNull();
    expect(screen.queryByRole('heading', { name: 'Overview', level: 1 })).toBeNull();
  });

  it('navigates between overview and account and keeps the location in the hash', async () => {
    handler = (path) =>
      path === '/api/auth/me' ? jsonResponse(PRINCIPAL) : jsonResponse({}, 404);
    mountShell();
    await screen.findByRole('heading', { name: 'Overview', level: 1 });

    fireEvent.click(screen.getByRole('link', { name: 'Account' }));
    expect(await screen.findByRole('heading', { name: 'Account', level: 1 })).toBeTruthy();
    expect(await screen.findByRole('heading', { name: 'Identity', level: 2 })).toBeTruthy();
    expect(window.location.hash).toBe('#/account');

    fireEvent.click(screen.getByRole('link', { name: 'Overview' }));
    expect(await screen.findByRole('heading', { name: 'Overview', level: 1 })).toBeTruthy();
    expect(window.location.hash).toBe('#/overview');
  });

  it('navigates to the Projects management destination', async () => {
    handler = (path) => {
      if (path === '/api/auth/me') return jsonResponse(PRINCIPAL);
      if (path === '/api/v1/repository') {
        return jsonResponse({
          status: 'ready',
          repositoryId: 'repo-1',
          kind: 'user',
          schemaVersion: 2,
          storageLayout: 'v2',
          canProvision: false,
        });
      }
      if (path === '/api/v1/projects') return jsonResponse({ items: [] });
      return jsonResponse({}, 404);
    };
    mountShell();
    await screen.findByRole('heading', { name: 'Overview', level: 1 });

    const projects = screen.getByRole('link', { name: 'Projects' });
    fireEvent.click(projects);
    expect(window.location.hash).toBe('#/projects');
    expect(await screen.findByRole('heading', { name: 'Projects', level: 1 })).toBeTruthy();
    expect(
      await screen.findByRole('heading', {
        name: 'Project list',
        level: 2,
      }),
    ).toBeTruthy();
  });

  it('switches and persists the theme through the existing provider', async () => {
    handler = (path) =>
      path === '/api/auth/me' ? jsonResponse(PRINCIPAL) : jsonResponse({}, 404);
    mountShell();
    await screen.findByRole('heading', { name: 'Overview', level: 1 });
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
    await screen.findByRole('heading', { name: 'Overview', level: 1 });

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
    await screen.findByRole('heading', { name: 'Overview', level: 1 });
    fireEvent.click(screen.getByRole('link', { name: 'Account' }));
    await screen.findByRole('heading', { name: 'Identity', level: 2 });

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
    await screen.findByRole('heading', { name: 'Overview', level: 1 });

    fireEvent.click(screen.getByRole('link', { name: 'Sessions' }));

    expect(await screen.findByRole('heading', { name: 'Sessions', level: 1 })).toBeTruthy();
    expect(
      await screen.findByRole('heading', { name: 'Your sessions', level: 2 }),
    ).toBeTruthy();
    expect(window.location.hash).toBe('#/sessions');
  });

  it('renders a single h1, contextual PageInfo help, and zero duplicate page titles across all eight destinations', async () => {
    handler = (path) => {
      if (path === '/api/auth/me') return jsonResponse(PRINCIPAL);
      if (path === '/api/v1/repository') return jsonResponse({ status: 'not_provisioned' });
      if (path === '/api/auth/sessions') return jsonResponse([SESSION_ROW]);
      return jsonResponse({}, 404);
    };

    mountShell();
    await screen.findByRole('heading', { name: 'Overview', level: 1 });

    const destinations = [
      { linkName: 'Overview', section: 'overview' as const },
      { linkName: 'Memories', section: 'memories' as const },
      { linkName: 'Proposals', section: 'proposals' as const },
      { linkName: 'Search', section: 'search' as const },
      { linkName: 'Projects', section: 'projects' as const },
      { linkName: 'Archive', section: 'archive' as const },
      { linkName: 'Account', section: 'account' as const },
      { linkName: 'Sessions', section: 'sessions' as const },
    ];

    for (const { linkName, section } of destinations) {
      fireEvent.click(screen.getByRole('link', { name: linkName }));
      const expected = PAGE_HELP[section];
      const h1s = await screen.findAllByRole('heading', { level: 1 });
      expect(h1s).toHaveLength(1);
      expect(h1s[0].textContent).toBe(expected.title);

      // No duplicate page-title heading in the content region.
      const duplicateHeadings = screen
        .queryAllByRole('heading', { name: expected.title })
        .filter((heading) => heading.tagName !== 'H1');
      expect(duplicateHeadings).toHaveLength(0);

      const infoButton = screen.getByRole('button', { name: expected.label });
      fireEvent.click(infoButton);
      const dialog = screen.getByRole('dialog', { name: expected.title });
      expect(dialog.textContent).toContain(expected.description);
    }
  });

  it('dismisses an open PageInfo popover when navigating between sections and shows fresh help', async () => {
    handler = (path) => {
      if (path === '/api/auth/me') return jsonResponse(PRINCIPAL);
      if (path === '/api/v1/repository') return jsonResponse({ status: 'not_provisioned' });
      return jsonResponse({}, 404);
    };

    mountShell();
    await screen.findByRole('heading', { name: 'Overview', level: 1 });

    fireEvent.click(screen.getByRole('button', { name: 'About Overview' }));
    expect(screen.getByRole('dialog', { name: 'Overview' })).toBeTruthy();

    fireEvent.click(screen.getByRole('link', { name: 'Account' }));
    await screen.findByRole('heading', { name: 'Account', level: 1 });
    expect(screen.queryByRole('dialog')).toBeNull();

    fireEvent.click(screen.getByRole('button', { name: 'About Account' }));
    const accountDialog = screen.getByRole('dialog', { name: 'Account' });
    expect(accountDialog.textContent).toContain(PAGE_HELP.account.description);
    expect(accountDialog.textContent).not.toContain(PAGE_HELP.overview.description);
  });

  it('dismisses an open PageInfo popover when the mobile drawer opens', async () => {
    compact = true;
    handler = (path) => {
      if (path === '/api/auth/me') return jsonResponse(PRINCIPAL);
      if (path === '/api/v1/repository') return jsonResponse({ status: 'not_provisioned' });
      return jsonResponse({}, 404);
    };

    mountShell();
    await screen.findByRole('heading', { name: 'Overview', level: 1 });

    fireEvent.click(screen.getByRole('button', { name: 'About Overview' }));
    expect(screen.getByRole('dialog', { name: 'Overview' })).toBeTruthy();

    fireEvent.click(screen.getByRole('button', { name: 'Open navigation' }));
    expect(document.querySelector('[data-page-info="true"]')).toBeNull();
  });

  it.each([true, false])('keeps search first when index integrity is %s', async (integrity) => {
    handler = (path) => {
      if (path === '/api/auth/me') return jsonResponse(PRINCIPAL);
      if (path === '/api/v1/repository') return jsonResponse({ status: 'ready' });
      if (path === '/api/v1/index') {
        return jsonResponse({ installed: true, integrity, indexed: 1, documents: 1 });
      }
      return jsonResponse({ items: [], pendingCount: 0 });
    };

    mountShell();
    fireEvent.click(await screen.findByRole('link', { name: 'Search' }));
    await screen.findByText(integrity ? 'healthy' : 'inconsistent');
    expect(screen.queryByRole('heading', { name: 'Results' })).toBeNull();
    expect(screen.getByRole('form', { name: 'Search memories' })).toBeTruthy();
    if (integrity) {
      expect(screen.queryByRole('button', { name: 'Rebuild index' })).toBeNull();
      fireEvent.click(screen.getByRole('button', { name: 'Details' }));
    }
    expect(screen.getByRole('button', { name: 'Rebuild index' })).toBeTruthy();
  });

  it('keeps a single h1, no skipped heading levels, and PageInfo help on ready views', async () => {
    handler = (path) => {
      if (path === '/api/auth/me') return jsonResponse(PRINCIPAL);
      if (path === '/api/v1/repository') {
        return jsonResponse({
          status: 'ready',
          repositoryId: 'repo-1',
          kind: 'user',
          schemaVersion: 2,
          storageLayout: 'v2',
          canProvision: false,
        });
      }
      if (path.startsWith('/api/v1/memories')) {
        return jsonResponse({ items: [], nextCursor: null });
      }
      if (path.startsWith('/api/v1/graph')) {
        return jsonResponse({
          memories: [],
          relationships: [],
          truncated: false,
        });
      }
      if (path === '/api/v1/index') {
        return jsonResponse({
          installed: true,
          formatVersion: 2,
          documents: 0,
          indexed: 0,
          removed: 0,
          stale: 0,
          invalid: 0,
          integrity: true,
          readiness: 'ready',
          semanticAvailable: true,
        });
      }
      if (path === '/api/v1/agent-proposals') {
        return jsonResponse({ pendingCount: 0, items: [] });
      }
      if (path === '/api/v1/projects') return jsonResponse({ items: [] });
      if (path === '/api/auth/sessions') return jsonResponse([SESSION_ROW]);
      return jsonResponse({}, 404);
    };

    // jsdom cannot host the neural map canvas, so this ready-view check uses
    // the list presentation. The map itself is covered by the browser harness.
    window.localStorage.setItem(
      `memory-atlas:memories-display:${PRINCIPAL.principal_id}:v1`,
      JSON.stringify({
        view: 'list',
        connectionsVisible: true,
        recentVisible: true,
        legendVisible: true,
      }),
    );

    mountShell();
    await screen.findByRole('heading', { name: 'Overview', level: 1 });

    const destinations = [
      { linkName: 'Overview', section: 'overview' as const, readyHeading: 'Recent memories' },
      { linkName: 'Memories', section: 'memories' as const, readyHeading: 'All memories' },
      { linkName: 'Proposals', section: 'proposals' as const, readyHeading: 'Proposal queue' },
      { linkName: 'Search', section: 'search' as const, readyHeading: 'Keyword index' },
      {
        linkName: 'Projects',
        section: 'projects' as const,
        readyHeading: 'Project list',
      },
      { linkName: 'Archive', section: 'archive' as const, readyHeading: 'Archived in this session' },
      { linkName: 'Account', section: 'account' as const, readyHeading: 'Identity' },
      { linkName: 'Sessions', section: 'sessions' as const, readyHeading: 'Your sessions' },
    ];

    for (const { linkName, section, readyHeading } of destinations) {
      fireEvent.click(screen.getByRole('link', { name: linkName }));
      const expected = PAGE_HELP[section];
      expect(await screen.findByRole('heading', { name: expected.title, level: 1 })).toBeTruthy();
      expect(screen.getAllByRole('heading', { level: 1 })).toHaveLength(1);
      expect(
        await screen.findByRole('heading', { name: readyHeading, level: 2 }),
      ).toBeTruthy();
      expect(screen.queryByRole('heading', { name: expected.title, level: 2 })).toBeNull();

      const headings = screen.getAllByRole('heading');
      const levels = headings.map((heading) => Number(heading.tagName.slice(1)));
      for (let index = 1; index < levels.length; index += 1) {
        expect(levels[index] - levels[index - 1]).toBeLessThanOrEqual(1);
      }

      fireEvent.click(screen.getByRole('button', { name: expected.label }));
      expect(screen.getByRole('dialog', { name: expected.title }).textContent).toContain(
        expected.description,
      );
      fireEvent.keyDown(document, { key: 'Escape' });
    }
  });
});
