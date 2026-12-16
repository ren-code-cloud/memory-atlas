import { cleanup, renderHook, waitFor } from '@testing-library/react';
import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import type { ReactNode } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { useMemoryEvolutionQuery } from './useMemoryEvolutionQuery';
import type { KnowledgeEvolutionResultView } from '@/features/archive';

type FetchHandler = (path: string, init?: RequestInit) => Promise<{ ok: boolean; status: number; json: () => Promise<unknown> }>;

let handler: FetchHandler;

function jsonResponse(body: unknown, status = 200) {
  return Promise.resolve({
    ok: status >= 200 && status < 300,
    status,
    json: () => Promise.resolve(body),
    text: () => Promise.resolve(JSON.stringify(body)),
  });
}

function mountHook(memoryId: string | null) {
  const client = new QueryClient({
    defaultOptions: { queries: { retry: false, refetchOnWindowFocus: false } },
  });
  const wrapper = ({ children }: { children: ReactNode }) => (
    <QueryClientProvider client={client}>{children}</QueryClientProvider>
  );
  return renderHook(() => useMemoryEvolutionQuery(memoryId), { wrapper });
}

function evolutionResult(memoryId: string): KnowledgeEvolutionResultView {
  return {
    status: 'available',
    memoryId,
    origin: {
      memoryId,
      sessionId: 'session-1',
      topicId: null,
      sourceRecordIds: ['record-1'],
      occurredAt: '2026-08-24T10:00:00.000Z',
      resolution: 'resolved',
      detail: 'origin resolved from Memory provenance',
    },
    events: [{
      evolutionId: 'evolution-1',
      eventType: 'validated',
      status: 'observed',
      signal: 'validated',
      sourceMemoryId: memoryId,
      originSessionId: 'session-1',
      originTopicId: null,
      targetMemoryId: null,
      targetSessionId: 'session-2',
      targetTopicId: null,
      observedAt: '2026-08-25T10:00:00.000Z',
      evidence: [],
      explanation: 'A human actor reported this Memory as useful after using it.',
    }],
    rejected: [],
    analysis: { laterSessionsExamined: 2, candidatesAnalysed: 1, candidatesSkipped: 1, limit: 25 },
    meta: { provider: 'deterministic-only', promptVersion: 'deterministic-only', durationMs: 3 },
  };
}

beforeEach(() => {
  vi.stubGlobal('fetch', vi.fn((url: string | URL | Request, init?: RequestInit) => {
    const path = String(url).replace(/^https?:\/\/[^/]+/, '');
    return handler(path, init);
  }) as unknown as typeof fetch);
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

describe('useMemoryEvolutionQuery', () => {
  it('TEST B: fetches GET /api/memories/:id/evolution and returns the payload with markdown split out', async () => {
    const calls: string[] = [];
    handler = (path) => {
      calls.push(path);
      if (path === '/api/memories/mem-1/evolution') {
        return jsonResponse({ ...evolutionResult('mem-1'), markdown: '# Knowledge Evolution' });
      }
      return jsonResponse({ error: 'unexpected' }, 404);
    };

    const { result } = mountHook('mem-1');
    await waitFor(() => expect(result.current.data).toBeDefined());

    expect(calls).toEqual(['/api/memories/mem-1/evolution']);
    expect(result.current.data?.evolution.memoryId).toBe('mem-1');
    expect(result.current.data?.evolution.events[0]?.eventType).toBe('validated');
    expect(result.current.data?.markdown).toBe('# Knowledge Evolution');
  });

  it('TEST B (idle): does not fetch when no memory is selected', async () => {
    handler = () => jsonResponse({ error: 'unexpected' }, 500);
    const { result } = mountHook(null);
    expect(result.current.fetchStatus).toBe('idle');
    expect(result.current.data).toBeUndefined();
  });

  it('TEST F: API failure surfaces an honest error without retrying', async () => {
    handler = () => jsonResponse({ error: 'internal_error', message: 'boom' }, 500);
    const { result } = mountHook('mem-2');
    await waitFor(() => expect(result.current.isError).toBe(true));
    expect(result.current.data).toBeUndefined();
  });
});
