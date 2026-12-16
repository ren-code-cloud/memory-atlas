import { cleanup, renderHook, waitFor } from '@testing-library/react';
import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import type { ReactNode } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { useMemoryKnowledgeGraphQuery } from './useMemoryKnowledgeGraphQuery';
import type { KnowledgeGraphSnapshotView } from '@/features/archive';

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
  return renderHook(() => useMemoryKnowledgeGraphQuery(memoryId), { wrapper });
}

function snapshotResult(seedId: string): KnowledgeGraphSnapshotView {
  return {
    generatedAt: '2026-08-26T10:00:00.000Z',
    seedIds: [seedId],
    scope: { projectId: null, corpus: 'canonical' },
    traversal: {
      seedIds: [seedId],
      nodes: [{
        id: seedId,
        nodeType: 'memory',
        title: 'Queue drain uses backpressure accounting',
        summary: 'The queue drain path applies backpressure accounting before acking.',
        status: 'active',
        projectId: null,
        corpus: 'canonical',
        provenance: { sourceCount: 1, sessionIds: ['session-1'] },
      }],
      edges: [],
      paths: [],
      depth: 0,
      omittedNodes: 0,
      truncated: false,
      limits: { maxDepth: 2, maxNodes: 40, maxEdges: 80, maxPaths: 40 },
      epistemicStatus: 'observed',
    },
    lineage: [],
    contradictions: {
      nodes: [],
      conflictEdges: [],
      unresolvedCount: 0,
      projects: [],
      propagation: 'direct_only',
      explanation: 'Only directly asserted contradictions are shown.',
    },
    clusters: [],
    dependencies: [],
    patterns: [],
    statistics: {
      seedCount: 1,
      nodesVisited: 1,
      edgesVisited: 0,
      pathCount: 0,
      omittedNodes: 0,
      queries: 3,
    },
    limits: { maxDepth: 2, maxNodes: 40, maxEdges: 80, maxPaths: 40 },
    governance: 'Graph intelligence is derived and advisory.',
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

describe('useMemoryKnowledgeGraphQuery', () => {
  it('TEST G1: fetches GET /api/knowledge-graph/:id and returns the snapshot', async () => {
    const calls: string[] = [];
    handler = (path, init) => {
      calls.push(`${init?.method ?? 'GET'} ${path}`);
      if (path === '/api/knowledge-graph/mem-1') {
        return jsonResponse(snapshotResult('mem-1'));
      }
      return jsonResponse({ error: 'unexpected' }, 404);
    };

    const { result } = mountHook('mem-1');
    await waitFor(() => expect(result.current.data).toBeDefined());

    expect(calls).toEqual(['GET /api/knowledge-graph/mem-1']);
    expect(result.current.data?.seedIds).toEqual(['mem-1']);
    expect(result.current.data?.traversal.nodes).toHaveLength(1);
    expect(result.current.data?.governance).toContain('derived and advisory');
  });

  it('TEST G1 (idle): does not fetch when no memory is selected', async () => {
    handler = () => jsonResponse({ error: 'unexpected' }, 500);
    const { result } = mountHook(null);
    expect(result.current.fetchStatus).toBe('idle');
    expect(result.current.data).toBeUndefined();
  });

  it('TEST G1 (error): API failure surfaces an honest error without retrying', async () => {
    handler = () => jsonResponse({ error: 'internal_error', message: 'boom' }, 500);
    const { result } = mountHook('mem-2');
    await waitFor(() => expect(result.current.isError).toBe(true));
    expect(result.current.data).toBeUndefined();
  });
});
