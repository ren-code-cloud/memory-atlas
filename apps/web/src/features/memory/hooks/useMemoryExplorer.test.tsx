import { act, renderHook, waitFor } from '@testing-library/react';
import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import type { ReactNode } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { useMemoryExplorer } from './useMemoryExplorer';
import { ENVELOPE, KESTREL_ID, EMPLOYEE_ID, ROOT_CAUSE_ID } from '../api/fixtures';
import type { MemoryWithProvenance } from '../api/adapter';

type FetchHandler = (url: string, init?: RequestInit) => Promise<{ ok: boolean; status: number; json: () => Promise<unknown>; text: () => Promise<string> }>;

let handler: FetchHandler;

function jsonResponse(body: unknown, status = 200) {
  return Promise.resolve({
    ok: status >= 200 && status < 300,
    status,
    json: () => Promise.resolve(body),
    text: () => Promise.resolve(JSON.stringify(body)),
  });
}

function mountExplorer() {
  const client = new QueryClient({
    defaultOptions: { queries: { retry: false, refetchOnWindowFocus: false } },
  });
  const wrapper = ({ children }: { children: ReactNode }) => (
    <QueryClientProvider client={client}>{children}</QueryClientProvider>
  );
  return renderHook(() => useMemoryExplorer(), { wrapper });
}

beforeEach(() => {
  vi.stubGlobal('fetch', vi.fn((url: string | URL | Request, init?: RequestInit) => {
    const path = String(url).replace(/^https?:\/\/[^/]+/, '');
    return handler(path, init);
  }) as unknown as typeof fetch);
});

afterEach(() => {
  vi.unstubAllGlobals();
});

describe('useMemoryExplorer — real backend envelopes', () => {
  it('TEST 5+6: selecting a Recent memory resolves a non-null memory with detail data', async () => {
    handler = (path) => {
      if (path === '/api/graph') return jsonResponse(ENVELOPE);
      if (path === '/api/memories') return jsonResponse(ENVELOPE.memories.filter((m) => m.status === 'active'));
      return jsonResponse({ error: 'unexpected' }, 404);
    };

    const { result } = mountExplorer();

    await waitFor(() => expect(result.current.timeline.data).toHaveLength(3));
    await waitFor(() => expect(result.current.graph.data?.nodes).toHaveLength(3));

    act(() => result.current.selection.selectMemory(KESTREL_ID));

    const selected = result.current.selectedMemory;
    expect(selected).not.toBeNull();
    expect(selected!.id).toBe(KESTREL_ID);
    expect(selected!.title).toBe('Adopt the Kestrel React frontend stack');
    expect(selected!.summary).toContain('Kestrel React');
    expect((selected as MemoryWithProvenance).sources).toHaveLength(1);

    // Related memories derive from the REAL relationship graph.
    expect(result.current.relatedMemories.map((m) => m.id)).toEqual([ROOT_CAUSE_ID]);
  });

  it('TEST 5 (decoupling): selection still resolves when the graph request fails', async () => {
    handler = (path) => {
      if (path === '/api/graph') return jsonResponse({ error: 'internal_error', message: 'boom' }, 500);
      if (path === '/api/memories') return jsonResponse(ENVELOPE.memories.filter((m) => m.status === 'active'));
      return jsonResponse({ error: 'unexpected' }, 404);
    };

    const { result } = mountExplorer();
    await waitFor(() => expect(result.current.graph.isError).toBe(true));
    await waitFor(() => expect(result.current.timeline.data).toHaveLength(3));

    act(() => result.current.selection.selectMemory(EMPLOYEE_ID));

    const selected = result.current.selectedMemory;
    expect(selected).not.toBeNull();
    expect(selected!.id).toBe(EMPLOYEE_ID);
    expect(selected!.title).toContain('Employee self endpoint');

    // Degraded but honest: without graph data there are no known connections.
    expect(result.current.relatedMemories).toEqual([]);
  });

  it('clearing selection closes the details path', async () => {
    handler = (path) => {
      if (path === '/api/graph') return jsonResponse(ENVELOPE);
      if (path === '/api/memories') return jsonResponse(ENVELOPE.memories.filter((m) => m.status === 'active'));
      return jsonResponse({ error: 'unexpected' }, 404);
    };
    const { result } = mountExplorer();
    await waitFor(() => expect(result.current.graph.data).not.toBeNull());

    act(() => result.current.selection.selectMemory(KESTREL_ID));
    expect(result.current.selectedMemory).not.toBeNull();

    act(() => result.current.selection.clearSelection());
    expect(result.current.selectedMemory).toBeNull();
    expect(result.current.relatedMemories).toEqual([]);
  });

  it('TEST 13: selecting a memory also fetches its Phase 13 evolution endpoint', async () => {
    const evolutionCalls: string[] = [];
    handler = (path) => {
      if (path === '/api/graph') return jsonResponse(ENVELOPE);
      if (path === '/api/memories') return jsonResponse(ENVELOPE.memories.filter((m) => m.status === 'active'));
      if (/^\/api\/memories\/[^/]+\/evolution$/.test(path)) {
        evolutionCalls.push(path);
        return jsonResponse({
          status: 'available',
          memoryId: KESTREL_ID,
          origin: { memoryId: KESTREL_ID, sessionId: 'session-1', topicId: null, sourceRecordIds: [], occurredAt: null, resolution: 'partial', detail: 'x' },
          events: [],
          rejected: [],
          analysis: { laterSessionsExamined: 0, candidatesAnalysed: 0, candidatesSkipped: 0, limit: 25 },
          meta: { provider: 'deterministic-only', promptVersion: 'deterministic-only', durationMs: 1 },
        });
      }
      return jsonResponse({ error: 'unexpected' }, 404);
    };

    const { result } = mountExplorer();
    await waitFor(() => expect(result.current.timeline.data).toHaveLength(3));

    act(() => result.current.selection.selectMemory(KESTREL_ID));
    await waitFor(() => expect(result.current.evolution.data).toBeDefined());

    expect(evolutionCalls).toEqual([`/api/memories/${KESTREL_ID}/evolution`]);
    expect(result.current.selectedMemory).not.toBeNull();
  });

  it('TEST 13 (degraded): evolution failure never breaks memory selection or details', async () => {
    handler = (path) => {
      if (path === '/api/graph') return jsonResponse(ENVELOPE);
      if (path === '/api/memories') return jsonResponse(ENVELOPE.memories.filter((m) => m.status === 'active'));
      if (/^\/api\/memories\/[^/]+\/evolution$/.test(path)) {
        return jsonResponse({ error: 'internal_error', message: 'evolution down' }, 500);
      }
      return jsonResponse({ error: 'unexpected' }, 404);
    };

    const { result } = mountExplorer();
    await waitFor(() => expect(result.current.timeline.data).toHaveLength(3));

    act(() => result.current.selection.selectMemory(KESTREL_ID));
    await waitFor(() => expect(result.current.evolution.isError).toBe(true));

    // The details surface remains fully usable: selection, memory, related.
    expect(result.current.selectedMemory).not.toBeNull();
    expect(result.current.selectedMemory!.id).toBe(KESTREL_ID);
    expect(result.current.relatedMemories.map((m) => m.id)).toEqual([ROOT_CAUSE_ID]);
  });

  it('TEST 15: selecting memories fetches per-memory graph snapshots scoped to each selection', async () => {
    const snapshotCalls: string[] = [];
    const snapshotFor = (seedId: string) => ({
      generatedAt: '2026-08-26T10:00:00.000Z',
      seedIds: [seedId],
      scope: { projectId: null, corpus: 'canonical' },
      traversal: {
        seedIds: [seedId],
        nodes: [],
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
      statistics: { seedCount: 1, nodesVisited: 0, edgesVisited: 0, pathCount: 0, omittedNodes: 0, queries: 3 },
      limits: { maxDepth: 2, maxNodes: 40, maxEdges: 80, maxPaths: 40 },
      governance: 'Graph intelligence is derived and advisory.',
    });
    handler = (path) => {
      if (path === '/api/graph') return jsonResponse(ENVELOPE);
      if (path === '/api/memories') return jsonResponse(ENVELOPE.memories.filter((m) => m.status === 'active'));
      const snapshotMatch = /^\/api\/knowledge-graph\/([^/]+)$/.exec(path);
      if (snapshotMatch) {
        snapshotCalls.push(path);
        return jsonResponse(snapshotFor(snapshotMatch[1]));
      }
      return jsonResponse({ error: 'unexpected' }, 404);
    };

    const { result } = mountExplorer();
    await waitFor(() => expect(result.current.timeline.data).toHaveLength(3));

    act(() => result.current.selection.selectMemory(KESTREL_ID));
    await waitFor(() => expect(result.current.graphSnapshot.data?.seedIds).toEqual([KESTREL_ID]));

    // Selection change issues a NEW scoped fetch; the exposed snapshot always
    // belongs to the current selection, never the previous memory.
    act(() => result.current.selection.selectMemory(EMPLOYEE_ID));
    await waitFor(() => expect(result.current.graphSnapshot.data?.seedIds).toEqual([EMPLOYEE_ID]));

    expect(snapshotCalls).toEqual([
      `/api/knowledge-graph/${KESTREL_ID}`,
      `/api/knowledge-graph/${EMPLOYEE_ID}`,
    ]);
    expect(result.current.selectedMemory!.id).toBe(EMPLOYEE_ID);
  });

  it('TEST 15 (degraded): snapshot failure never breaks memory selection or details', async () => {
    handler = (path) => {
      if (path === '/api/graph') return jsonResponse(ENVELOPE);
      if (path === '/api/memories') return jsonResponse(ENVELOPE.memories.filter((m) => m.status === 'active'));
      if (path.startsWith('/api/knowledge-graph/')) {
        return jsonResponse({ error: 'internal_error', message: 'graph down' }, 500);
      }
      return jsonResponse({ error: 'unexpected' }, 404);
    };

    const { result } = mountExplorer();
    await waitFor(() => expect(result.current.timeline.data).toHaveLength(3));

    act(() => result.current.selection.selectMemory(KESTREL_ID));
    await waitFor(() => expect(result.current.graphSnapshot.isError).toBe(true));

    expect(result.current.selectedMemory).not.toBeNull();
    expect(result.current.selectedMemory!.id).toBe(KESTREL_ID);
    expect(result.current.relatedMemories.map((m) => m.id)).toEqual([ROOT_CAUSE_ID]);
  });
});
