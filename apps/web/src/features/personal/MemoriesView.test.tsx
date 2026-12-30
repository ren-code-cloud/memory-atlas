import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { AuthProvider } from '@/features/auth';
import { MemoriesView } from './MemoriesView';
import type { MemoryDetail } from './types';

function memory(id: string, title: string, revision: number): MemoryDetail {
  return {
    id,
    title,
    summary: title + ' summary',
    content: title + ' body',
    knowledgeType: 'decision',
    importance: 'medium',
    confidence: 0.8,
    tags: [],
    featureIds: [],
    scope: 'workspace',
    projectId: null,
    lifecycle: 'active',
    revision,
    createdAt: '2026-12-10T10:00:00Z',
    updatedAt: '2026-12-10T10:00:00Z',
    origin: 'human',
    integrity: 'integrity-' + id,
    relationships: [],
  };
}

const MEMORIES = [memory('m-1', 'First memory', 2), memory('m-2', 'Second memory', 1)];

function respond(path: string): [unknown, number] {
  if (path === '/api/v1/repository') return [{ status: 'ready' }, 200];
  if (path.startsWith('/api/v1/graph')) {
    return [
      {
        memories: MEMORIES,
        relationships: [
          { sourceMemoryId: 'm-1', targetMemoryId: 'm-2', kind: 'references', origin: 'confirmed' },
        ],
        truncated: false,
      },
      200,
    ];
  }
  const found = MEMORIES.find((item) => path === '/api/v1/memories/' + item.id);
  if (found) return [found, 200];
  if (path.startsWith('/api/v1/memories?')) return [{ items: MEMORIES, nextCursor: null }, 200];
  return [{ error: 'authentication_failed' }, 401];
}

let consoleError: ReturnType<typeof vi.spyOn>;

beforeEach(() => {
  const media = { matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() };
  vi.stubGlobal('matchMedia', () => media);
  // jsdom cannot host the 3D canvas, so the view starts in the library.
  const store = { getItem: () => JSON.stringify({ view: 'list' }), setItem: vi.fn() };
  vi.stubGlobal('localStorage', store);
  vi.stubGlobal('fetch', (input: RequestInfo | URL) => {
    const [body, status] = respond(String(input));
    return Promise.resolve({
      ok: status === 200,
      status,
      headers: new Headers(),
      json: () => Promise.resolve(body),
    });
  });
  consoleError = vi.spyOn(console, 'error').mockImplementation(() => {});
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

function mount() {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  render(
    <QueryClientProvider client={client}>
      <AuthProvider>
        <MemoriesView initialMemoryId={null} onOpenArchive={() => {}} />
      </AuthProvider>
    </QueryClientProvider>,
  );
}

it('opens a memory with its links and revisions without console errors', async () => {
  mount();
  fireEvent.click(await screen.findByRole('button', { name: /First memory/ }));
  expect(await screen.findByText('First memory body')).toBeTruthy();
  expect(screen.getAllByText('Confirmed links (1)')).toHaveLength(1);
  expect(screen.getAllByText('Revision history')).toHaveLength(1);
  expect(consoleError).not.toHaveBeenCalled();
});

it('closes the link preview and revision history when another memory opens', async () => {
  mount();
  fireEvent.click(await screen.findByRole('button', { name: /First memory/ }));
  await screen.findByText('First memory body');
  const history = () => screen.getByText('Revision history').closest('details')!;
  history().open = true;
  fireEvent.click(screen.getByRole('button', { name: /Outgoing · references/ }));
  fireEvent.click(screen.getByRole('button', { name: 'Open memory →' }));

  expect(await screen.findByText('Second memory body')).toBeTruthy();
  await waitFor(() => expect(screen.queryByText('First memory body')).toBeNull());
  expect(screen.getAllByText('Confirmed links (1)')).toHaveLength(1);
  expect(history().open).toBe(false);
  expect(screen.queryByRole('button', { name: '← Close preview' })).toBeNull();
  expect(consoleError).not.toHaveBeenCalled();
});
