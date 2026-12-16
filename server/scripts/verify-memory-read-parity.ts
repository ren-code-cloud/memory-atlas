/**
 * verify-memory-read-parity.ts — differential contract verification for the
 * four read-only memory routes (GET /api/memories, GET /api/memories/:id,
 * GET /api/memories/:id/relationships, GET /api/graph).
 *
 * Reads the shared battery in contracts/fixtures/memory-read.battery.json,
 * drives the REAL createApiServer boundary offline (seed-driven in-memory
 * store, mock providers, dead-pinned DATABASE_URL), and asserts this side's
 * recorded column ("ts") per row.
 *
 * Modes:
 *   RECORD=1  capture the actual {status, body} per row into the path in
 *             RECORD_OUT (used once, while building the battery columns);
 *             never asserts.
 *   default   assert mode: every row's actual response must equal row.ts.
 *
 * Fully offline: no database (dead-pinned before any import), no LLM, no
 * network beyond loopback-to-self. Read-only with respect to production
 * code: this script never mutates it.
 */
process.env['DATABASE_URL'] = 'postgres://probe-offline:probe-offline@127.0.0.1:1/probe_dead_pool';

import { readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { strict as assert } from 'node:assert';
import type { AddressInfo } from 'node:net';
import type { Server } from 'node:http';
import type { MemoryAtlasStore } from '../src/application/ports';
import type { Memory, MemoryRelationship } from '../../src/domain';

interface SeedMemory extends Memory {}
interface SeedRow {
  id: string;
  createdAt: string;
}
interface Seed {
  projects: SeedRow[];
  memories: SeedMemory[];
  relationships: MemoryRelationship[];
}

interface RowExpect {
  status?: number;
  note?: string;
}

interface Recorded {
  status: number;
  body: unknown;
}

interface Row {
  id: string;
  surface: 'anon' | 'token';
  seedSet: 'primary' | 'empty';
  method: string;
  path: string;
  authorization?: string;
  expect: RowExpect;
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

function sortedByCreatedAt<T extends { createdAt: string }>(rows: T[]): T[] {
  return rows
    .slice()
    .sort((a, b) => (a.createdAt < b.createdAt ? -1 : a.createdAt > b.createdAt ? 1 : 0));
}

function buildStore(seed: Seed): MemoryAtlasStore {
  const byId = new Map(seed.memories.map((memory) => [memory.id, memory]));
  const store = {
    projects: {
      list: async () => sortedByCreatedAt(seed.projects),
      getById: async () => null,
    },
    features: {},
    sessions: { getById: async () => null },
    rawRecords: { listBySession: async () => [] },
    memories: {
      listByProject: async (projectId: string | null) =>
        sortedByCreatedAt(
          seed.memories.filter((memory) =>
            projectId === null ? memory.scope === 'global' : memory.projectId === projectId,
          ),
        ),
      listByTag: async (normalizedTag: string) =>
        sortedByCreatedAt(
          seed.memories.filter((memory) => memory.tags.includes(normalizedTag)),
        ),
      getById: async (id: string) => byId.get(id) ?? null,
      getByIds: async () => [],
      searchLexical: async () => [],
      saveWithDecision: async () => ({}),
    },
    relationships: {
      listForMemory: async (memoryId: string) => ({
        outgoing: seed.relationships.filter(
          (relationship) => relationship.sourceMemoryId === memoryId,
        ),
        incoming: seed.relationships.filter(
          (relationship) => relationship.targetMemoryId === memoryId,
        ),
      }),
      listAll: async () => sortedByCreatedAt(seed.relationships),
    },
    supersedence: {},
  };
  return store as unknown as MemoryAtlasStore;
}

function requestOnce(
  port: number,
  method: string,
  path: string,
  authorization?: string,
): Promise<{ status: number; body: unknown }> {
  return new Promise((resolve, reject) => {
    const req = import('node:http').then(({ request }) => {
      const outgoing = request(
        { host: '127.0.0.1', port, method, path },
        (response: import('node:http').IncomingMessage) => {
          const chunks: Buffer[] = [];
          response.on('data', (chunk: Buffer) => chunks.push(chunk));
          response.on('end', () => {
            const raw = Buffer.concat(chunks).toString('utf-8');
            const body = raw.length === 0 ? null : JSON.parse(raw);
            resolve({ status: response.statusCode ?? 0, body });
          });
        },
      );
      outgoing.on('error', reject);
      if (authorization) outgoing.setHeader('authorization', authorization);
      outgoing.end();
    });
    void req;
  });
}

async function main(): Promise<void> {
  const batteryPath = join(process.cwd(), 'contracts', 'fixtures', 'memory-read.battery.json');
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
      { provider: new MockEmbeddingProvider(), repository: {} as never },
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
    const key = `${row.surface}:${row.seedSet}`;
    const existing = surfaces.get(key);
    if (existing !== undefined) return existing;
    return startSurface(key, battery.seeds[row.seedSet], row.surface === 'token' ? TOKEN : undefined);
  };

  const captured: Record<string, Recorded> = {};
  let failures = 0;
  for (const row of battery.rows) {
    const target = await port(row);
    const actual = await requestOnce(target, row.method, row.path, row.authorization);
    if (record) {
      captured[row.id] = { status: actual.status, body: actual.body };
      continue;
    }
    const expected = row.ts;
    let ok = expected !== null && expected.status === actual.status;
    if (ok && expected) {
      try {
        assert.deepStrictEqual(actual.body, expected.body);
      } catch {
        ok = false;
      }
    }
    if (!ok) {
      failures += 1;
      console.error(
        `[memory-read-parity][ts] FAIL ${row.id}: expected`,
        JSON.stringify(expected),
        'actual',
        JSON.stringify({ status: actual.status, body: actual.body }),
      );
    }
  }

  for (const server of servers) server.close();
  if (record && recordOut) {
    writeFileSync(recordOut, JSON.stringify(captured, null, 2) + '\n');
    console.log(`[memory-read-parity][ts] recorded ${Object.keys(captured).length} rows`);
    return;
  }
  if (failures > 0) {
    console.error(`[memory-read-parity][ts] ${failures} row(s) failed`);
    process.exit(1);
  }
  console.log(`[memory-read-parity][ts] all ${battery.rows.length} rows asserted against the ts column`);
}

main().catch((error: unknown) => {
  console.error('parity runner crashed:', error);
  process.exit(1);
});
