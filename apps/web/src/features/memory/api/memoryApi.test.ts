import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { searchMemoryApi } from './memoryApi';
import type { BackendMemory } from './adapter';

function backendMemory(overrides: Partial<BackendMemory> = {}): BackendMemory {
  return {
    id: '01a03c6c-0000-7000-8000-000000000001',
    title: 'Kontext relay drops messages under load',
    type: 'problem',
    scope: 'project',
    projectId: null,
    featureIds: [],
    content: 'content',
    createdAt: '2026-08-26T00:00:00.000Z',
    updatedAt: '2026-08-26T00:00:00.000Z',
    summary: 'Messages drop under load.',
    tags: ['retrieval'],
    status: 'active',
    origin: 'human',
    sources: [],
    ...overrides,
  };
}

type FetchStub = (url: string, init?: RequestInit) => Promise<{
  ok: boolean;
  status: number;
  json: () => Promise<unknown>;
  text?: () => Promise<string>;
}>;

function stubFetch(handler: FetchStub): void {
  // Normalizes the minimal Response stub: apiFetch reads .text() on failures.
  vi.stubGlobal('fetch', vi.fn((url: string | URL | Request, init?: RequestInit) =>
    handler(String(url), init).then((response) => ({
      ...response,
      text: response.text ?? (() => Promise.resolve('')),
    }))) as unknown as typeof fetch);
}

beforeEach(() => {
  vi.unstubAllGlobals();
});

afterEach(() => {
  vi.unstubAllGlobals();
});

describe('searchMemoryApi hybrid contract', () => {
  it('guards the 2-character minimum without any network call', async () => {
    const fetchSpy = vi.fn();
    vi.stubGlobal('fetch', fetchSpy as unknown as typeof fetch);
    expect(await searchMemoryApi(' x ')).toEqual([]);
    expect(await searchMemoryApi('x')).toEqual([]);
    expect(fetchSpy).not.toHaveBeenCalled();
  });

  it('maps hybrid fields (score, matchType, similarity, duplicates)', async () => {
    stubFetch(() => Promise.resolve({
      ok: true,
      status: 200,
      json: () => Promise.resolve({
        results: [{
          memory: backendMemory(),
          score: 0.976411,
          matchType: 'exact',
          similarity: 0.921,
          duplicateResultsCollapsed: 21,
        }],
      }),
    }));
    const results = await searchMemoryApi('kontext relay');
    expect(results).toHaveLength(1);
    expect(results[0].score).toBe(0.976411);
    expect(results[0].matchType).toBe('exact');
    expect(results[0].similarity).toBe(0.921);
    expect(results[0].duplicateResultsCollapsed).toBe(21);
    expect(results[0].memory.title).toContain('Kontext relay');
  });

  it('falls back to similarity for legacy servers that send no score', async () => {
    stubFetch(() => Promise.resolve({
      ok: true,
      status: 200,
      json: () => Promise.resolve({
        results: [{ memory: backendMemory(), similarity: 0.42 }],
      }),
    }));
    const results = await searchMemoryApi('anything at all');
    expect(results[0].score).toBe(0.42);
    expect(results[0].matchType).toBeUndefined();
    expect(results[0].duplicateResultsCollapsed).toBe(0);
  });

  it('dedupes identical memory ids defensively', async () => {
    stubFetch(() => Promise.resolve({
      ok: true,
      status: 200,
      json: () => Promise.resolve({
        results: [
          { memory: backendMemory(), score: 1 },
          { memory: backendMemory(), score: 0.5 },
        ],
      }),
    }));
    const results = await searchMemoryApi('anything at all');
    expect(results).toHaveLength(1);
  });

  it('returns an honest empty list WITHOUT fetching the whole corpus (fallback removed)', async () => {
    const requestedUrls: string[] = [];
    stubFetch((url) => {
      requestedUrls.push(url);
      return Promise.resolve({ ok: true, status: 200, json: () => Promise.resolve({ results: [] }) });
    });
    const results = await searchMemoryApi('zzzqqx flibbertigibbet');
    expect(results).toEqual([]);
    expect(requestedUrls).toHaveLength(1);
    expect(requestedUrls[0]).toContain('/api/memories/search');
    expect(requestedUrls.some((url) => url.endsWith('/api/memories'))).toBe(false);
  });

  it('propagates API failures instead of masking them as empty results', async () => {
    stubFetch(() => Promise.resolve({
      ok: false,
      status: 502,
      json: () => Promise.resolve({ error: 'embedding_unavailable' }),
    }));
    await expect(searchMemoryApi('anything at all')).rejects.toThrow('API 502');
  });
});
