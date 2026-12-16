/**
 * Embedding adapter validation: infrastructure adapters isolated from the
 * application. Covers mock determinism/semantics, normalization
 * gates, and the OpenAI-compatible wire protocol against a local throwaway
 * HTTP server (no external network, no API key).
 * Run: pnpm run test:embedding-adapter
 */
import { createServer, type Server } from 'node:http';
import type { AddressInfo } from 'node:net';
import {
  MockEmbeddingProvider,
  fnv1a32,
  mockEmbeddingModeFromEnv,
} from '../src/infrastructure/llm/mockEmbeddingProvider';
import {
  buildEmbeddingBody,
  embeddingConfigFromEnv,
  OpenAiCompatibleEmbeddingProvider,
  parseEmbeddingResponse,
} from '../src/infrastructure/llm/openAiCompatibleEmbeddingProvider';
import { EmbeddingProviderError } from '../src/application/errors';
import { EMBEDDING_DIMENSION, l2Normalize } from '../src/application/services/embeddingInput';

const failures: string[] = [];

function check(label: string, ok: boolean, detail?: string): void {
  console.log(`[${ok ? 'PASS' : 'FAIL'}] ${label}${!ok && detail ? ` — ${detail}` : ''}`);
  if (!ok) failures.push(label);
}

async function expectEmbeddingError(
  label: string,
  kind: EmbeddingProviderError['kind'],
  attempt: () => unknown,
): Promise<void> {
  try {
    await attempt();
    check(label, false, 'did not throw');
  } catch (error) {
    check(
      label,
      error instanceof EmbeddingProviderError && error.kind === kind,
      `got ${(error as Error).constructor.name}/${(error as { kind?: string }).kind}`,
    );
  }
}

function expectSyncEmbeddingError(
  label: string,
  kind: EmbeddingProviderError['kind'],
  attempt: () => unknown,
): void {
  try {
    attempt();
    check(label, false, 'did not throw');
  } catch (error) {
    check(
      label,
      error instanceof EmbeddingProviderError && error.kind === kind,
      `got ${(error as Error).constructor.name}/${(error as { kind?: string }).kind}`,
    );
  }
}

function cosine(a: number[], b: number[]): number {
  let dot = 0;
  for (let i = 0; i < a.length; i += 1) dot += a[i] * b[i];
  return dot;
}

function unit(vector: number[]): boolean {
  const norm = Math.sqrt(vector.reduce((sum, c) => sum + c * c, 0));
  return Math.abs(norm - 1) < 1e-9;
}

interface FakeBehavior {
  status?: number;
  body?: unknown;
  rawBody?: string;
  contentType?: string;
  delayMs?: number;
}

function startFakeProvider(behavior: FakeBehavior): Promise<{ server: Server; url: string }> {
  return new Promise((resolve) => {
    const server = createServer((_req, res) => {
      const respond = (): void => {
        res.statusCode = behavior.status ?? 200;
        if (behavior.rawBody !== undefined) {
          res.setHeader('content-type', behavior.contentType ?? 'text/html');
          res.end(behavior.rawBody);
        } else {
          res.setHeader('content-type', 'application/json');
          res.end(JSON.stringify(behavior.body ?? {}));
        }
      };
      if (behavior.delayMs) setTimeout(respond, behavior.delayMs);
      else respond();
    });
    server.listen(0, '127.0.0.1', () => {
      const { port } = server.address() as AddressInfo;
      resolve({ server, url: `http://127.0.0.1:${port}/v1` });
    });
  });
}

function adapterFor(
  url: string,
  overrides: Partial<{ model: string; dimensions: number; timeoutMs: number }> = {},
): OpenAiCompatibleEmbeddingProvider {
  return new OpenAiCompatibleEmbeddingProvider({
    baseUrl: url,
    apiKey: undefined,
    model: 'test-embed-model',
    dimensions: EMBEDDING_DIMENSION,
    timeoutMs: 2_000,
    ...overrides,
  });
}

async function main(): Promise<void> {
  // --- Mock provider: determinism --------------------------------------------
  const mock = new MockEmbeddingProvider();

  const text = 'Decision. Standardize on React with TypeScript. Tags: frontend, react';
  const first = (await mock.embed({ inputs: [text] })).vectors[0];
  const second = (await mock.embed({ inputs: [text] })).vectors[0];
  check('mock vector is byte-reproducible for identical input',
    JSON.stringify(first) === JSON.stringify(second));
  check('re-embedding identical input has cosine similarity ~1',
    Math.abs(second.reduce((sum, c, i) => sum + c * first[i], 0) - 1) < 1e-9);
  check('mock vectors are 768-dimensional',
    first.length === EMBEDDING_DIMENSION && mock.dimensions === 768 && mock.identity.provider === 'mock');
  check('mock meta reports dimensions + normalized',
    (await mock.embed({ inputs: [text] })).meta.dimensions === 768 &&
    (await mock.embed({ inputs: [text] })).meta.normalized === true);

  // Batch alignment.
  const batch = await mock.embed({ inputs: [text, 'unrelated query about databases'] });
  check('batch returns exactly one vector per input', batch.vectors.length === 2);

  // --- Mock provider: deterministic semantic structure ------------------------
  const related = (await mock.embed({ inputs: ['React with TypeScript frontend decision'] })).vectors[0];
  const unrelated = (await mock.embed({ inputs: ['RBAC authorization service centralization'] })).vectors[0];
  check('related text scores high similarity (> 0.7)', cosine(first, related) > 0.7,
    String(cosine(first, related)));
  check('related text outranks unrelated text', cosine(first, related) > cosine(first, unrelated));
  check('unrelated texts stay near-orthogonal (< 0.35)', Math.abs(cosine(first, unrelated)) < 0.35);

  // Hash determinism sanity: pure integer math.
  check('fnv1a32 is stable',
    fnv1a32('react') === fnv1a32('react') && fnv1a32('react') !== fnv1a32('vue'));

  // --- Normalization gate ------------------------------------------------------
  check('l2Normalize keeps unit vectors unit',
    unit(l2Normalize(Array.from({ length: 768 }, () => 1 / Math.sqrt(768)), 768)));
  await expectEmbeddingError('NaN component -> malformed', 'malformed', () =>
    l2Normalize([Number.NaN, ...Array.from({ length: 767 }, () => 0.1)], 768));
  await expectEmbeddingError('Infinity component -> malformed', 'malformed', () =>
    l2Normalize([Infinity, ...Array.from({ length: 767 }, () => 0.1)], 768));
  await expectEmbeddingError('empty vector -> malformed', 'malformed', () => l2Normalize([], 768));
  await expectEmbeddingError('zero-norm vector -> malformed', 'malformed', () =>
    l2Normalize(new Array<number>(768).fill(0), 768));
  await expectEmbeddingError('767 dims -> dimension_mismatch', 'dimension_mismatch', () =>
    l2Normalize(Array.from({ length: 767 }, () => 0.1), 768));
  await expectEmbeddingError('769 dims -> dimension_mismatch', 'dimension_mismatch', () =>
    l2Normalize(Array.from({ length: 769 }, () => 0.1), 768));

  // --- Mock fault modes ---------------------------------------------------------
  // Transport-style faults throw at the adapter boundary.
  for (const [mode, kind] of [
    ['provider_error', 'unavailable'],
    ['timeout', 'timeout'],
    ['rate_limit', 'rate_limit'],
  ] as const) {
    await expectEmbeddingError(`mock mode ${mode} -> ${kind}`, kind, () =>
      new MockEmbeddingProvider(mode).embed({ inputs: ['x'] }));
  }
  // Payload-style faults return structurally broken vectors; the application
  // normalization gate is the boundary that rejects them.
  {
    const malformedVector = (await new MockEmbeddingProvider('malformed').embed({ inputs: ['x'] })).vectors[0];
    expectSyncEmbeddingError('mock mode malformed payload -> rejected by gate as malformed', 'malformed',
      () => l2Normalize(malformedVector, EMBEDDING_DIMENSION, 'mock'));
    const wrongDimVector = (await new MockEmbeddingProvider('dimension_mismatch').embed({ inputs: ['x'] })).vectors[0];
    expectSyncEmbeddingError('mock mode wrong-dimension payload -> rejected by gate as dimension_mismatch',
      'dimension_mismatch', () => l2Normalize(wrongDimVector, EMBEDDING_DIMENSION, 'mock'));
  }
  check('fault-mode env parsing falls back to normal',
    mockEmbeddingModeFromEnv({ MOCK_EMBEDDING_MODE: 'bogus' }) === 'normal' &&
    mockEmbeddingModeFromEnv({ MOCK_EMBEDDING_MODE: 'rate_limit' }) === 'rate_limit');

  // --- OpenAI-compatible adapter against a local fake provider ------------------
  const vec = Array.from({ length: EMBEDDING_DIMENSION }, (_, i) => (i + 1) / EMBEDDING_DIMENSION);
  const goodEnvelope = { data: [{ index: 0, embedding: vec }] };

  {
    const { server, url } = await startFakeProvider({ body: goodEnvelope });
    try {
      const result = await adapterFor(url).embed({ inputs: ['hello world'] });
      check('openai-compatible happy path returns aligned vector',
        result.vectors.length === 1 && result.vectors[0].length === EMBEDDING_DIMENSION &&
        result.meta.model === 'test-embed-model');
    } finally {
      server.close();
    }
  }

  {
    // Index echo reordering: out-of-order data must align to inputs.
    const { server, url } = await startFakeProvider({
      body: {
        data: [
          { index: 1, embedding: Array.from({ length: 768 }, () => 0.5) },
          { index: 0, embedding: vec },
        ],
      },
    });
    try {
      const result = await adapterFor(url).embed({ inputs: ['first', 'second'] });
      check('vectors realigned by provider index echo',
        result.vectors[0][0] === vec[0] && result.vectors[1][0] === 0.5);
    } finally {
      server.close();
    }
  }

  {
    const { server, url } = await startFakeProvider({
      body: { data: [{ index: 0, embedding: Array.from({ length: 1536 }, () => 0.1) }] },
    });
    try {
      await expectEmbeddingError('wrong model dimension -> dimension_mismatch', 'dimension_mismatch', () =>
        adapterFor(url).embed({ inputs: ['x'] }));
    } finally {
      server.close();
    }
  }

  {
    const { server, url } = await startFakeProvider({ status: 429, body: { error: 'slow down' } });
    try {
      await expectEmbeddingError('HTTP 429 -> rate_limit', 'rate_limit', () =>
        adapterFor(url).embed({ inputs: ['x'] }));
    } finally {
      server.close();
    }
  }

  {
    const { server, url } = await startFakeProvider({ status: 500, body: { error: 'boom' } });
    try {
      await expectEmbeddingError('HTTP 500 -> unavailable', 'unavailable', () =>
        adapterFor(url).embed({ inputs: ['x'] }));
    } finally {
      server.close();
    }
  }

  {
    const { server, url } = await startFakeProvider({ rawBody: '<html>bad gateway</html>' });
    try {
      await expectEmbeddingError('non-JSON body -> malformed', 'malformed', () =>
        adapterFor(url).embed({ inputs: ['x'] }));
    } finally {
      server.close();
    }
  }

  {
    const { server, url } = await startFakeProvider({ body: { nope: true } });
    try {
      await expectEmbeddingError('envelope without data array -> malformed', 'malformed', () =>
        adapterFor(url).embed({ inputs: ['x'] }));
    } finally {
      server.close();
    }
  }

  {
    const { server, url } = await startFakeProvider({
      body: { data: [{ index: 0, embedding: ['a', 'b'] }] },
    });
    try {
      await expectEmbeddingError('non-numeric components -> malformed', 'malformed', () =>
        adapterFor(url).embed({ inputs: ['x'] }));
    } finally {
      server.close();
    }
  }

  {
    const { server, url } = await startFakeProvider({ body: goodEnvelope, delayMs: 300 });
    try {
      await expectEmbeddingError('delayed response past timeoutMs -> timeout', 'timeout', () =>
        adapterFor(url, { timeoutMs: 50 }).embed({ inputs: ['x'] }));
    } finally {
      server.close();
    }
  }

  {
    // Connection refused -> unavailable (no listener on port 9 / discard).
    await expectEmbeddingError('connection refused -> unavailable', 'unavailable', () =>
      adapterFor('http://127.0.0.1:9/v1').embed({ inputs: ['x'] }));
  }

  // Pure helpers.
  const body = buildEmbeddingBody(['a', 'b'], 'm');
  check('request body carries model + inputs array',
    body.model === 'm' && JSON.stringify(body.input) === JSON.stringify(['a', 'b']));
  check('config defaults read env conventions',
    embeddingConfigFromEnv({ OPENAI_BASE_URL: 'http://x/v1/', OPENAI_EMBEDDING_MODEL: 'm1' }).baseUrl === 'http://x/v1' &&
    embeddingConfigFromEnv({}).model === 'nomic-embed-text' &&
    embeddingConfigFromEnv({}).dimensions === 768);

  expectSyncEmbeddingError('parse: non-object envelope -> malformed', 'malformed', () => parseEmbeddingResponse('nope', 1));
  expectSyncEmbeddingError('parse: missing data array -> malformed', 'malformed', () => parseEmbeddingResponse({}, 1));
  expectSyncEmbeddingError('parse: count mismatch -> malformed', 'malformed', () => parseEmbeddingResponse(goodEnvelope, 2));
  const parsed = parseEmbeddingResponse(goodEnvelope, 1);
  check('parse: valid envelope returns one aligned vector',
    parsed.length === 1 && parsed[0].length === EMBEDDING_DIMENSION && parsed[0][0] === vec[0]);

  console.log(failures.length === 0 ? '\nEMBEDDING ADAPTER VALIDATION: ALL PASS'
    : `\nEMBEDDING ADAPTER VALIDATION: ${failures.length} FAILURE(S)`);
  if (failures.length > 0) process.exitCode = 1;
}

main().catch((error: Error) => {
  console.error(`Embedding adapter validation crashed: ${error.message}`);
  process.exitCode = 1;
});
