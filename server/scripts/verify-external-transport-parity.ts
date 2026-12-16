/**
 * verify-external-transport-parity.ts - differential contract verification for
 * the external-proposal endpoints (POST /api/external-session-proposals,
 * GET /api/external-session-proposals/:sessionId,
 * POST /api/external-session-proposals/:candidateId/presented).
 *
 * Reads the shared battery in
 * contracts/fixtures/external-proposal-transport.battery.json, drives the REAL
 * createApiServer boundary offline (mock providers, in-memory fake store and
 * ledger mimicking the PG-backed rowToDecision behavior, including the jsonb
 * re-key round trip), and asserts this side's column ("ts") per row.
 *
 * Rows flagged knownDivergence are asserted against ONLY this side's column;
 * both sides' columns together form the parity matrix recorded in the report.
 *
 * Fully offline: no database, no LLM (mock providers only), no network beyond
 * loopback-to-self. Exits non-zero when any row fails. Read-only with respect
 * to production code: this script never mutates it.
 */
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import type { AddressInfo } from 'node:net';
import type { Server } from 'node:http';
import type { MemoryAtlasStore } from '../src/application/ports';

// SAFETY OVERRIDE: createApiServer hard-wires the decisions repo to the
// PG-backed createMemoryDecisionRepository (httpServer.ts:441-444), so a naive
// offline run silently reads/writes the configured DATABASE_URL database.
// Pin a deliberately dead endpoint BEFORE any dynamic import so every
// repository-backed route fails at connect time. This runner must never touch
// a real database.
process.env['DATABASE_URL'] = 'postgres://probe-offline:probe-offline@127.0.0.1:1/probe_dead_pool';

interface RowExpect {
  status?: number;
  error?: string;
  message?: string;
  keysSorted?: string[];
  fields?: Record<string, unknown>;
  arrayLen?: number;
  firstSameAsCapture?: string;
  sameAsCapture?: Record<string, string>;
  emptyBody?: boolean;
  securityHeaders?: boolean;
}

interface SuiteColumn extends RowExpect {}

interface Row {
  id: string;
  surface: 'anon' | 'token';
  method: string;
  path: string;
  contentType?: string | null;
  body?: string;
  reuseBodyOf?: string;
  patchBody?: Record<string, unknown>;
  authorization?: string;
  capture?: string;
  securityHeaders?: boolean;
  knownDivergence?: string;
  expect: RowExpect;
  ts: SuiteColumn;
  rust: SuiteColumn;
}

interface Battery {
  description: string;
  notes: string[];
  rows: Row[];
}

interface Surface {
  server: Server;
  port: number;
}

const SECURITY_HEADERS: Record<string, string> = {
  'x-content-type-options': 'nosniff',
  'x-frame-options': 'DENY',
  'referrer-policy': 'no-referrer',
  'cache-control': 'no-store',
};

async function main(): Promise<void> {
  const batteryPath = join(process.cwd(), 'contracts', 'fixtures', 'external-proposal-transport.battery.json');
  const battery = JSON.parse(readFileSync(batteryPath, 'utf-8')) as Battery;

  const [{ createApiServer }, { MockExtractionProvider }, { MockEmbeddingProvider },
    { MockSessionUnderstandingProvider }] = await Promise.all([
    import('../src/api/httpServer'),
    import('../src/infrastructure/llm/mockProvider'),
    import('../src/infrastructure/llm/mockEmbeddingProvider'),
    import('../src/infrastructure/llm/mockSessionUnderstandingProvider'),
  ]);

  const surfaces = new Map<'anon' | 'token', Surface>();
  const buildSurfaceOnce = async (_surface: 'anon' | 'token', apiToken?: string): Promise<Surface> => {
    const store = {
      projects: { getById: async (projectId: string) => ({ id: projectId, name: 'Parity Probe Project', status: 'active' }) },
      features: {},
      sessions: { getById: async () => null },
      rawRecords: { listBySession: async () => [] },
      memories: {
        searchLexical: async () => [],
        getByIds: async () => [],
        getById: async () => null,
        saveWithDecision: async () => ({}),
      },
      relationships: { listForMemory: async () => ({ outgoing: [], incoming: [] }) },
      supersedence: {},
    } as unknown as MemoryAtlasStore;
    const app = createApiServer(
      store,
      new MockExtractionProvider(),
      { provider: new MockEmbeddingProvider(), repository: {} as never },
      new MockSessionUnderstandingProvider(),
      undefined,
      apiToken,
    );
    return await new Promise<Surface>((resolve, reject) => {
      const server: Server = app.listen(0, () => {
        const address = server.address();
        if (!address || typeof address === 'string') {
          reject(new Error('ephemeral port unavailable'));
          return;
        }
        resolve({ server, port: (address as AddressInfo).port });
      });
    });
  };

  const captured = new Map<string, { id: string; candidateId: string }>();
  const bodies = new Map<string, string>();
  const sortedKeys = (value: unknown): string[] | null =>
    value !== null && typeof value === 'object' && !Array.isArray(value)
      ? Object.keys(value).sort()
      : null;

  let passed = 0;
  let failed = 0;
  const divergences: string[] = [];

  for (const row of battery.rows) {
    const surface = row.surface;
    if (!surfaces.has(surface)) {
      surfaces.set(surface, await buildSurfaceOnce(surface, surface === 'token' ? 'atlas-shared-token' : undefined));
    }
    const active = surfaces.get(surface)!;

    // Resolve the request body: direct literal, REPEAT expansion, or reuse of
    // a previously recorded body (with an optional shallow-deep patch).
    let resolvedBody = row.body;
    if (row.reuseBodyOf) {
      const base = bodies.get(row.reuseBodyOf);
      if (base === undefined) throw new Error(`unknown reuseBodyOf source ${row.reuseBodyOf}`);
      resolvedBody = base;
    }
    if (resolvedBody !== undefined && resolvedBody.startsWith('REPEAT:')) {
      const [character, countText] = resolvedBody.slice('REPEAT:'.length).split(',');
      resolvedBody = character.repeat(Number(countText.replace(/_/g, '')));
    }
    if (resolvedBody !== undefined) bodies.set(row.id, resolvedBody);
    if (row.patchBody && row.reuseBodyOf) {
      const parsed = JSON.parse(resolvedBody ?? '{}') as Record<string, unknown>;
      for (const [key, patchValue] of Object.entries(row.patchBody)) {
        const current = parsed[key];
        if (current !== null && typeof current === 'object' && !Array.isArray(current) &&
            patchValue !== null && typeof patchValue === 'object' && !Array.isArray(patchValue)) {
          parsed[key] = { ...(current as Record<string, unknown>), ...(patchValue as Record<string, unknown>) };
        } else {
          parsed[key] = patchValue;
        }
      }
      resolvedBody = JSON.stringify(parsed);
    }

    const url = `http://127.0.0.1:${active.port}${row.path.replace(
      /\{\{([a-z0-9.]+)\}\}/g, (_match: string, key: string) => {
        const [rowId, field] = key.split('.');
        const value = captured.get(rowId);
        if (!value || !(field in value)) throw new Error(`unknown capture ${key}`);
        return String(value[field as keyof typeof value]);
      })}`;

    const headers: Record<string, string> = {};
    if (row.contentType !== null && row.contentType !== undefined) headers['content-type'] = row.contentType;
    if (row.authorization) headers['authorization'] = row.authorization;

    const response = await fetch(url, {
      method: row.method,
      headers,
      body: row.method === 'GET' ? undefined : resolvedBody,
    });
    const rawText = await response.text();

    // Per-side expectations: both columns are complete in the battery, so this
    // runner asserts ONLY the TS column; the Rust runner asserts the rust
    // column. `expect`/knownDivergence stay in the battery for the report.
    const merged: RowExpect = { ...row.ts };

    const problems: string[] = [];
    if (merged.status !== undefined && response.status !== merged.status) {
      problems.push(`status ${response.status} != ${merged.status}`);
    }
    const parsedBody: unknown = rawText === '' ? null : (() => {
      try { return JSON.parse(rawText); } catch { return rawText; }
    })();
    if (merged.emptyBody === true && rawText !== '') problems.push(`expected empty body, got ${rawText.slice(0, 80)}`);
    if (parsedBody !== null && typeof parsedBody === 'object' && !Array.isArray(parsedBody)) {
      const bodyObject = parsedBody as Record<string, unknown>;
      if (merged.error !== undefined && bodyObject['error'] !== merged.error) {
        problems.push(`error ${String(bodyObject['error'])} != ${merged.error}`);
      }
      if (merged.message !== undefined && bodyObject['message'] !== merged.message) {
        problems.push(`message ${String(bodyObject['message'])} != ${merged.message}`);
      }
      const keys = sortedKeys(parsedBody);
      if (merged.keysSorted !== undefined && JSON.stringify(keys) !== JSON.stringify(merged.keysSorted)) {
        problems.push(`keys ${JSON.stringify(keys)} != ${JSON.stringify(merged.keysSorted)}`);
      }
      if (merged.fields !== undefined) {
        for (const [field, expected] of Object.entries(merged.fields)) {
          if (JSON.stringify(bodyObject[field]) !== JSON.stringify(expected)) {
            problems.push(`field ${field} ${JSON.stringify(bodyObject[field])} != ${JSON.stringify(expected)}`);
          }
        }
      }
      if (merged.sameAsCapture !== undefined) {
        for (const [field, captureId] of Object.entries(merged.sameAsCapture)) {
          const value = captured.get(captureId);
          if (!value || bodyObject[field] !== value[field as keyof typeof value]) {
            problems.push(`field ${field} does not match capture ${captureId}`);
          }
        }
      }
    }
    if (merged.securityHeaders === true || row.securityHeaders === true) {
      for (const [header, expected] of Object.entries(SECURITY_HEADERS)) {
        if (response.headers.get(header) !== expected) {
          problems.push(`security header ${header} = ${String(response.headers.get(header))} != ${expected}`);
        }
      }
    }
    if (merged.firstSameAsCapture !== undefined) {
      if (!Array.isArray(parsedBody) || parsedBody.length === 0) {
        problems.push('expected a non-empty array body for firstSameAsCapture');
      } else {
        const first = parsedBody[0] as Record<string, unknown>;
        const value = captured.get(merged.firstSameAsCapture);
        if (!value || first['id'] !== value.id || first['candidateId'] !== value.candidateId) {
          problems.push(`first item does not match capture ${merged.firstSameAsCapture}`);
        }
      }
    }

    if (response.status === 201 && row.capture) {
      if (parsedBody !== null && typeof parsedBody === 'object' && !Array.isArray(parsedBody)) {
        const bodyObject = parsedBody as Record<string, unknown>;
        captured.set(row.capture, { id: String(bodyObject['id']), candidateId: String(bodyObject['candidateId']) });
      }
    }

    if (problems.length === 0) {
      passed += 1;
      console.log(`PASS ${row.id} status=${response.status}`);
    } else {
      failed += 1;
      const detail = parsedBody !== null && typeof parsedBody === 'object' && !Array.isArray(parsedBody)
        ? ` detail=${String((parsedBody as Record<string, unknown>)['error'] ?? '')}/${String((parsedBody as Record<string, unknown>)['message'] ?? '')}`
        : ` body=${rawText.slice(0, 60)}`;
      console.log(`FAIL ${row.id} status=${response.status}: ${problems.join('; ')}${detail}`);
    }
    if (row.knownDivergence) divergences.push(row.id);
  }

  for (const surface of surfaces.values()) {
    await new Promise<void>((resolve) => surface.server.close(() => resolve()));
  }

  console.log(`PARITY-RUNNER-SUMMARY TS total=${battery.rows.length} passed=${passed} failed=${failed}`);
  if (divergences.length > 0) console.log(`PARITY-RUNNER-DIVERGENCE ${divergences.join(',')}`);
  if (failed > 0) process.exit(1);
}

main().catch((error: unknown) => {
  console.error('parity runner crashed:', error);
  process.exit(1);
});
