/**
 * verify-memory-search-parity.ts — differential contract verification for
 * POST /api/memories/search.
 *
 * Reads the shared battery in contracts/fixtures/memory-search.battery.json,
 * drives the REAL createApiServer boundary offline: seed-driven fake store +
 * fake embedding repository (JS cosine over the battery's exact vectors,
 * mirroring the incumbent repositories' SQL semantics) + the REAL
 * MockEmbeddingProvider for query embeddings, with a dead-pinned DATABASE_URL.
 * Asserts this side's recorded column ("ts") per row.
 *
 * Modes:
 *   RECORD=1 + RECORD_OUT=<path>  capture actuals, assert nothing.
 *   default                       assert mode.
 *
 * Fully offline; read-only with respect to production code.
 */
process.env['DATABASE_URL'] = 'postgres://probe-offline:probe-offline@127.0.0.1:1/probe_dead_pool';

import { readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { strict as assert } from 'node:assert';
import type { AddressInfo } from 'node:net';
import type { Server } from 'node:http';
import type { MemoryAtlasStore } from '../src/application/ports';
import type { Memory, MemoryRelationship } from '../../src/domain';

interface SeedRow {
  id: string;
  createdAt: string;
}
interface Seed {
  projects: SeedRow[];
  memories: Memory[];
  embeddings: Array<{ memoryId: string; provider: string; model: string; vector: number[] }>;
}

interface Recorded {
  status: number;
  body: unknown;
}

interface Row {
  id: string;
  surface: 'anon' | 'token';
  method: string;
  path: string;
  body?: string;
  authorization?: string;
  expect?: { note?: string };
  ts: Recorded | null;
  rust: Recorded | null;
}

interface Battery {
  description: string;
  notes: string[];
  seeds: Record<string, Seed>;
  rows: Row[];
}

const TOKEN = 'atlas-parity-token';

/// Deletes the nondeterministic meta.durationMs before comparison.
function normalize(value: unknown): unknown {
  const clone = JSON.parse(JSON.stringify(value ?? null)) as Record<string, unknown>;
  if (clone && typeof clone === 'object' && clone.meta && typeof clone.meta === 'object') {
    delete (clone.meta as Record<string, unknown>).durationMs;
  }
  return clone;
}

function sortedByCreatedAt<T extends { createdAt: string }>(rows: T[]): T[] {
  return rows
    .slice()
    .sort((a, b) => (a.createdAt < b.createdAt ? -1 : a.createdAt > b.createdAt ? 1 : 0));
}

function buildStore(seed: Seed): MemoryAtlasStore {
  const byId = new Map(seed.memories.map((memory) => [memory.id, memory]));
  const projectIds = new Set(seed.projects.map((project) => project.id));
  const store = {
    projects: {
      list: async () => sortedByCreatedAt(seed.projects),
      getById: async (id: string) =>
        projectIds.has(id) ? { id, name: 'Seed Project', status: 'active' } : null,
    },
    features: {},
    sessions: { getById: async () => null },
    rawRecords: { listBySession: async () => [] },
    memories: {
      // JS mirror of the incumbent searchLexical: filters BEFORE scoring,
      // tiered score (exact 40 / ILIKE 20 / title token ×6 / tag token ×4 /
      // summary token ×2), score>0, ORDER BY score DESC, recency DESC, id ASC,
      // LIMIT.
      searchLexical: async (
        query: { phrase: string; tokens: string[] },
        filter: {
          statuses: string[];
          projectId?: string | null;
          scope?: string;
          type?: string;
          tag?: string;
          corpus?: string;
        },
        limit: number,
      ) => {
        const phrase = query.phrase.trim();
        if (phrase.length === 0 || limit < 1) return [];
        const corpusMatch = (memory: Memory): boolean =>
          filter.corpus === undefined ||
          filter.corpus === 'all' ||
          (memory.corpus ?? 'canonical') === filter.corpus;
        const tagMatch = (memory: Memory): boolean =>
          filter.tag === undefined || memory.tags.includes(filter.tag);
        const candidates = seed.memories.filter(
          (memory) =>
            filter.statuses.includes(memory.status) &&
            (filter.projectId === undefined ||
              memory.projectId === filter.projectId) &&
            (filter.scope === undefined || memory.scope === filter.scope) &&
            (filter.type === undefined || memory.type === filter.type) &&
            corpusMatch(memory) &&
            tagMatch(memory),
        );
        const scored = candidates.map((memory) => {
          const normalizedTitle = memory.title.trim().toLowerCase();
          let score = 0;
          let exactTitle = false;
          if (normalizedTitle === phrase.toLowerCase()) {
            score += 40;
            exactTitle = true;
          } else if (memory.title.toLowerCase().includes(phrase.toLowerCase())) {
            score += 20;
          }
          for (const token of query.tokens) {
            if (memory.title.toLowerCase().includes(token)) score += 6;
            if (memory.tags.some((tag) => tag.includes(token))) score += 4;
            if (memory.summary.toLowerCase().includes(token)) score += 2;
          }
          return { memoryId: memory.id, score, exactTitle };
        });
        const hits = scored
          .filter((hit) => hit.score > 0)
          .sort(
            (a, b) =>
              b.score - a.score ||
              (a.memoryId < b.memoryId ? -1 : a.memoryId > b.memoryId ? 1 : 0),
          );
        return hits.slice(0, limit);
      },
      getById: async (id: string) => byId.get(id) ?? null,
      getByIds: async (ids: string[]) => {
        const unique = [...new Set(ids)];
        return unique.flatMap((id) => {
          const memory = byId.get(id);
          return memory ? [memory] : [];
        });
      },
      saveWithDecision: async () => ({}),
    },
    relationships: {
      listForMemory: async (_memoryId: string) => ({
        outgoing: [] as MemoryRelationship[],
        incoming: [] as MemoryRelationship[],
      }),
      listAll: async () => [] as MemoryRelationship[],
    },
    supersedence: {},
  };
  return store as unknown as MemoryAtlasStore;
}

/// Fake embedding repository: JS cosine over the battery's exact vectors
/// (unit vectors; similarity = dot), with the incumbent's SQL semantics:
/// provider/model clauses, filters before ordering, ORDER BY similarity DESC,
/// recency DESC, id ASC, LIMIT.
function buildEmbeddingRepository(seed: Seed): Record<string, unknown> {
  const recencyOf = (memoryId: string): string => {
    const memory = seed.memories.find((candidate) => candidate.id === memoryId);
    return memory ? (memory.knowledgeEffectiveAt ?? memory.createdAt) : '';
  };
  return {
    searchSimilar: async (
      vector: number[],
      filter: {
        statuses: string[];
        projectId?: string | null;
        scope?: string;
        type?: string;
        tag?: string;
        corpus?: string;
      },
      limit: number,
      identity: { provider: string; model: string },
    ) => {
      const corpusMatch = (memory: Memory): boolean =>
        filter.corpus === undefined ||
        filter.corpus === 'all' ||
        (memory.corpus ?? 'canonical') === filter.corpus;
      const tagMatch = (memory: Memory): boolean =>
        filter.tag === undefined || memory.tags.includes(filter.tag);
      const hits = seed.embeddings
        .filter((record) => record.provider === identity.provider && record.model === identity.model)
        .map((record) => {
          const memory = seed.memories.find((candidate) => candidate.id === record.memoryId);
          if (!memory) return null;
          if (!filter.statuses.includes(memory.status)) return null;
          if (filter.projectId !== undefined && memory.projectId !== filter.projectId) return null;
          if (filter.scope !== undefined && memory.scope !== filter.scope) return null;
          if (filter.type !== undefined && memory.type !== filter.type) return null;
          if (!corpusMatch(memory)) return null;
          if (!tagMatch(memory)) return null;
          let similarity = 0;
          for (let index = 0; index < vector.length; index += 1) {
            similarity += vector[index] * record.vector[index];
          }
          return { memoryId: record.memoryId, similarity, provider: identity.provider, model: identity.model };
        })
        .filter((hit): hit is NonNullable<typeof hit> => hit !== null)
        .sort(
          (a, b) =>
            b.similarity - a.similarity ||
            recencyOf(b.memoryId).localeCompare(recencyOf(a.memoryId)) ||
            (a.memoryId < b.memoryId ? -1 : a.memoryId > b.memoryId ? 1 : 0),
        );
      return hits.slice(0, limit);
    },
    getStats: async (identity: { provider: string; model: string }) => ({
      embeddedMemories: seed.embeddings.filter(
        (record) => record.provider === identity.provider && record.model === identity.model,
      ).length,
    }),
  };
}

function requestOnce(
  port: number,
  method: string,
  path: string,
  body?: string,
  authorization?: string,
): Promise<{ status: number; body: unknown; headers: Record<string, string | string[] | undefined> }> {
  return new Promise((resolve, reject) => {
    void import('node:http').then(({ request }) => {
      const outgoing = request(
        { host: '127.0.0.1', port, method, path, headers: body !== undefined ? { 'content-type': 'application/json' } : {} },
        (response: import('node:http').IncomingMessage) => {
          const chunks: Buffer[] = [];
          response.on('data', (chunk: Buffer) => chunks.push(chunk));
          response.on('end', () => {
            const raw = Buffer.concat(chunks).toString('utf-8');
            const parsed = raw.length === 0 ? null : JSON.parse(raw);
            resolve({ status: response.statusCode ?? 0, body: parsed, headers: response.headers });
          });
        },
      );
      outgoing.on('error', reject);
      if (authorization) outgoing.setHeader('authorization', authorization);
      outgoing.end(body ?? undefined);
    });
  });
}

async function main(): Promise<void> {
  const batteryPath = join(process.cwd(), 'contracts', 'fixtures', 'memory-search.battery.json');
  const battery = JSON.parse(readFileSync(batteryPath, 'utf-8')) as Battery;
  const record = process.env['RECORD'] === '1';
  const recordOut = process.env['RECORD_OUT'];

  const [{ createApiServer }, { MockExtractionProvider }, { MockEmbeddingProvider }, { MockSessionUnderstandingProvider }] =
    await Promise.all([
      import('../src/api/httpServer'),
      import('../src/infrastructure/llm/mockProvider'),
      import('../src/infrastructure/llm/mockEmbeddingProvider'),
      import('../src/infrastructure/llm/mockSessionUnderstandingProvider'),
    ]);

  const servers: Server[] = [];
  const surfaces = new Map<string, number>();
  const startSurface = async (key: string, seed: Seed, apiToken?: string): Promise<number> => {
    const { createServer } = await import('node:http');
    const app = createApiServer(
      buildStore(seed),
      new MockExtractionProvider(),
      { provider: new MockEmbeddingProvider(), repository: buildEmbeddingRepository(seed) as never },
      new MockSessionUnderstandingProvider(),
      undefined,
      apiToken,
    );
    await new Promise<void>((resolve) => {
      const server = createServer(app);
      server.listen(0, '127.0.0.1', () => {
        servers.push(server);
        resolve();
      });
    });
    const port = (servers[servers.length - 1]?.address() as AddressInfo).port;
    surfaces.set(key, port);
    return port;
  };
  const port = async (row: Row): Promise<number> => {
    const key = `${row.surface}`;
    const existing = surfaces.get(key);
    if (existing !== undefined) return existing;
    return startSurface(key, battery.seeds.primary, row.surface === 'token' ? TOKEN : undefined);
  };

  const captured: Record<string, Recorded> = {};
  let failures = 0;
  for (const row of battery.rows) {
    const target = await port(row);
    const actual = await requestOnce(target, row.method, row.path, row.body, row.authorization);
    if (record) {
      captured[row.id] = { status: actual.status, body: actual.body };
      continue;
    }
    const expected = row.ts;
    let ok = expected !== null && expected.status === actual.status;
    if (ok && expected) {
      try {
        assert.deepStrictEqual(normalize(actual.body), normalize(expected.body));
      } catch {
        ok = false;
      }
    }
    if (!ok) {
      failures += 1;
      console.error(
        `[memory-search-parity][ts] FAIL ${row.id}: expected`,
        JSON.stringify(normalize(expected?.body ?? null)),
        'actual',
        JSON.stringify(normalize(actual.body)),
      );
    }
  }

  for (const server of servers) server.close();
  if (record && recordOut) {
    writeFileSync(recordOut, JSON.stringify(captured, null, 2) + '\n');
    console.log(`[memory-search-parity][ts] recorded ${Object.keys(captured).length} rows`);
    return;
  }
  if (failures > 0) {
    console.error(`[memory-search-parity][ts] ${failures} row(s) failed`);
    process.exit(1);
  }
  console.log(`[memory-search-parity][ts] all ${battery.rows.length} rows asserted against the ts column`);
}

main().catch((error: unknown) => {
  console.error('parity runner crashed:', error);
  process.exit(1);
});
