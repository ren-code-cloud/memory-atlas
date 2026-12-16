/**
 * Embedding persistence validation exercises the pgvector side table,
 * idempotency anchor, dimension protection, and canonical-Memory
 * safety against the REAL database.
 * Requires: docker compose up + migrations applied (0009_memory_embeddings).
 * Run: pnpm run test:embedding-persistence
 */
import type { PoolClient } from 'pg';
import {
  normalizeTag,
  type Feature,
  type Memory,
  type Project,
} from '../../src/domain';
import { closePool, getConfig, getPool } from '../src/infrastructure/database/connection';
import { createMemoryEmbeddingRepository, createPostgresStore } from '../src/infrastructure/database/repositories';
import { generateUuid7 } from '../src/infrastructure/uuid7';
import { EmbeddingProviderError } from '../src/application/errors';
import { MemoryEmbeddingService } from '../src/application/services/memoryEmbeddingService';
import { MemoryExtractionService } from '../src/application/services/memoryExtractionService';
import {
  EMBEDDING_DIMENSION,
  buildMemoryEmbeddingText,
  hashEmbeddingInput,
} from '../src/application/services/embeddingInput';
import { MOCK_EMBEDDING_MODEL, MockEmbeddingProvider } from '../src/infrastructure/llm/mockEmbeddingProvider';
import type { EmbeddingPort } from '../src/application/ports';

const failures: string[] = [];

function check(label: string, ok: boolean, detail?: string): void {
  console.log(`[${ok ? 'PASS' : 'FAIL'}] ${label}${!ok && detail ? ` — ${detail}` : ''}`);
  if (!ok) failures.push(label);
}

function iso(minutesOffset = 0): string {
  return new Date(Date.now() + minutesOffset * 60_000).toISOString();
}

/** Provider call-counting wrapper around the deterministic mock. */
class CountingMockProvider implements EmbeddingPort {
  readonly identity = { provider: 'mock', model: MOCK_EMBEDDING_MODEL };
  calls = 0;
  constructor(private readonly inner = new MockEmbeddingProvider()) {}
  async embed(request: Parameters<EmbeddingPort['embed']>[0]) {
    this.calls += 1;
    return this.inner.embed(request);
  }
}

/** Test double: same deterministic vectors, different model identity. */
class AltModelProvider implements EmbeddingPort {
  readonly identity = { provider: 'mock', model: 'mock-alt-model-v1' };
  constructor(private readonly inner = new MockEmbeddingProvider()) {}
  embed(request: Parameters<EmbeddingPort['embed']>[0]) {
    return this.inner.embed(request);
  }
}

async function approveMemory(
  extraction: MemoryExtractionService,
  projectId: string | null,
  scope: Memory['scope'],
  title: string,
  summary: string,
  tags: string[],
  type: Memory['type'] = 'technical_knowledge',
): Promise<Memory> {
  return extraction.extract({
    id: generateUuid7(),
    type,
    scope,
    projectId,
    featureIds: [],
    title,
    content: `${summary} Full statement recorded for the durable knowledge base.`,
    summary,
    importance: 'medium',
    confidence: 0.9,
    status: 'active',
    origin: 'human',
    tags,
    sources: [{ id: generateUuid7(), kind: 'human_entry', role: 'primary' }],
    createdAt: iso(),
    updatedAt: iso(),
  });
}

async function main(): Promise<void> {
  getConfig();
  const store = createPostgresStore();
  const embeddingsRepo = createMemoryEmbeddingRepository();
  const extraction = new MemoryExtractionService(store);
  const provider = new CountingMockProvider();
  const service = new MemoryEmbeddingService(store, embeddingsRepo, provider);

  // --- Fixture: one project-scoped approved memory ----------------------------
  const project: Project = {
    id: generateUuid7(), name: `Phase6-Embed-Persistence-${Date.now()}`, status: 'active',
    createdAt: iso(), updatedAt: iso(),
  };
  await store.projects.create(project);
  const feature: Feature = { id: generateUuid7(), projectId: project.id, name: 'Embeddings', status: 'active' };
  await store.features.create(feature);

  const memory = await approveMemory(
    extraction, project.id, 'project',
    'Standardize on React with TypeScript',
    'Frontend stack standardized to React and TypeScript.',
    ['Frontend ', ' frontend', 'React'],
  );

  // --- 1. Indexing persists a complete derived row -----------------------------
  const outcome = await service.indexMemory(memory.id);
  check('indexMemory reports embedded status', outcome.status === 'embedded');
  const stored = await embeddingsRepo.findByIdentity(memory.id, 'mock', MOCK_EMBEDDING_MODEL);
  check('embedding row persisted with full identity metadata',
    stored !== null && stored.provider === 'mock' && stored.model === MOCK_EMBEDDING_MODEL &&
    stored.dimensions === EMBEDDING_DIMENSION && stored.vector.length === EMBEDDING_DIMENSION);
  check('input_hash matches sha256(model \\n text) of the deterministic input',
    stored?.inputHash === hashEmbeddingInput(MOCK_EMBEDDING_MODEL, buildMemoryEmbeddingText(memory)));
  check('stored vector is unit-length (application-side L2 normalization)',
    Math.abs(Math.sqrt(stored!.vector.reduce((s, c) => s + c * c, 0)) - 1) < 1e-6);
  check('tags were normalized through the domain contract before embedding',
    buildMemoryEmbeddingText({ ...memory, tags: [normalizeTag(' Frontend '), 'react'] }) ===
    buildMemoryEmbeddingText(memory));

  // --- 1b. Approved content participates in the embedding input -------------
  check('approved Memory content participates in the embedding input',
    buildMemoryEmbeddingText({
      ...memory,
      content: 'Distinctive content vocabulary zephyrquartz ledger only here.',
    }) !== buildMemoryEmbeddingText(memory));
  check('content change marks the embedding stale (input_hash covers the new input)',
    hashEmbeddingInput(MOCK_EMBEDDING_MODEL, buildMemoryEmbeddingText({
      ...memory,
      content: 'Distinctive content vocabulary zephyrquartz ledger only here.',
    })) !== hashEmbeddingInput(MOCK_EMBEDDING_MODEL, buildMemoryEmbeddingText(memory)));
  check('bounded content keeps the tag frame inside the composite guard',
    (() => {
      const long = buildMemoryEmbeddingText({ ...memory, content: 'x'.repeat(12_000) });
      return long.length <= 8_000 + 1 && long.includes('Tags: frontend, react');
    })());

  // --- 2. Idempotency: identical input short-circuits the provider -------------
  const callsAfterFirst = provider.calls;
  const repeat = await service.indexMemory(memory.id);
  check('re-indexing identical input returns current without provider call',
    repeat.status === 'current' && provider.calls === callsAfterFirst);
  const rowCount = await getPool().query<{ count: string }>(
    'SELECT count(*)::text AS count FROM memory_embeddings WHERE memory_id = $1', [memory.id]);
  check('no duplicate rows after repeated indexing', Number(rowCount.rows[0].count) === 1);

  // --- 3. Staleness: changed input refreshes in place --------------------------
  // Approved memories are content-immutable today; simulate a future content
  // edit directly so the input_hash staleness path is proven end-to-end.
  const client: PoolClient = await getPool().connect();
  let refreshedAtBefore = '';
  try {
    refreshedAtBefore = stored!.embeddedAt;
    await client.query('UPDATE memories SET title = $2 WHERE id = $1',
      [memory.id, 'Standardize on Vue with TypeScript']);
  } finally {
    client.release();
  }
  const refreshed = await service.indexMemory(memory.id);
  check('changed input triggers refresh (not reuse)', refreshed.status === 'embedded');
  const refreshedRow = await embeddingsRepo.findByIdentity(memory.id, 'mock', MOCK_EMBEDDING_MODEL);
  check('refresh replaced vector + input_hash + embedded_at on the SAME row',
    Number((await getPool().query(
      'SELECT count(*)::text AS count FROM memory_embeddings WHERE memory_id = $1', [memory.id],
    )).rows[0].count) === 1 &&
    refreshedRow!.inputHash !== stored!.inputHash &&
    refreshedRow!.embeddedAt >= refreshedAtBefore);
  // Restore canonical content for later checks.
  const restore: PoolClient = await getPool().connect();
  try {
    await restore.query('UPDATE memories SET title = $2 WHERE id = $1', [memory.id, memory.title]);
  } finally {
    restore.release();
  }

  // --- 4. Dimension protection BEFORE persistence --------------------------------
  const dimVictim = await approveMemory(
    extraction, project.id, 'project',
    'Wrong-dimension victim', 'This memory must never receive an embedding.', ['protection'],
  );
  class WrongDimProvider implements EmbeddingPort {
    readonly identity = { provider: 'mock', model: 'wrong-dim-model' };
    async embed(): Promise<import('../src/application/ports').EmbeddingResult> {
      throw new EmbeddingProviderError('dimension_mismatch', 'returned 767 dimensions ≠ configured 768', 'mock');
    }
  }
  const wrongDimService = new MemoryEmbeddingService(store, embeddingsRepo, new WrongDimProvider());
  let rejectedCleanly = false;
  try {
    await wrongDimService.indexMemory(dimVictim.id);
  } catch (error) {
    rejectedCleanly = error instanceof EmbeddingProviderError && error.kind === 'dimension_mismatch';
  }
  const victimRows = await getPool().query(
    'SELECT 1 FROM memory_embeddings WHERE memory_id = $1', [dimVictim.id]);
  check('wrong-dimension vector rejected as dimension_mismatch', rejectedCleanly);
  check('wrong-dimension failure wrote NO row', victimRows.rowCount === 0);

  // DB-level belt-and-braces: the column itself refuses other dims.
  let dbRejected = false;
  try {
    await getPool().query(
      `INSERT INTO memory_embeddings (id, memory_id, provider, model, dim, embedding, input_hash, embedded_at)
       VALUES ($1, $2, 'mock', 'db-check', 767, ('[' || array_to_string(array_fill(0.1, ARRAY[767]), ',') || ']')::vector, 'x', now())`,
      [generateUuid7(), dimVictim.id],
    );
  } catch {
    dbRejected = true;
  }
  check('database CHECK rejects dim ≠ 768', dbRejected);

  // --- 5. Canonical memory survives provider failure ------------------------------
  class ExplodingProvider implements EmbeddingPort {
    readonly identity = { provider: 'mock', model: MOCK_EMBEDDING_MODEL };
    async embed(): Promise<import('../src/application/ports').EmbeddingResult> {
      throw new EmbeddingProviderError('unavailable', 'provider down', 'mock');
    }
  }
  const fragile = new MemoryEmbeddingService(store, embeddingsRepo, new ExplodingProvider());
  let exploded = false;
  try {
    await fragile.indexMemory(dimVictim.id);
  } catch (error) {
    exploded = error instanceof EmbeddingProviderError && error.kind === 'unavailable';
  }
  const survivor = await store.memories.getById(dimVictim.id);
  check('provider failure surfaces as unavailable', exploded);
  check('canonical Memory untouched by provider failure',
    survivor !== null && survivor.status === 'active' && survivor.title === 'Wrong-dimension victim');

  // --- 6. Two models coexist; queries pin one representation ----------------------
  const altService = new MemoryEmbeddingService(store, embeddingsRepo, new AltModelProvider());
  await service.indexMemory(dimVictim.id); // primary identity first
  await altService.indexMemory(dimVictim.id);
  const models = (await getPool().query<{ model: string }>(
    'SELECT DISTINCT model FROM memory_embeddings WHERE memory_id = $1 ORDER BY model', [dimVictim.id],
  )).rows.map((r) => r.model).sort();
  check('separate identities create separate rows',
    JSON.stringify(models) === JSON.stringify([MOCK_EMBEDDING_MODEL, 'mock-alt-model-v1'].sort()),
    models.join(','));

  const filterProbeVector = Array.from({ length: EMBEDDING_DIMENSION }, () => 0.5);
  for (const model of [MOCK_EMBEDDING_MODEL, 'mock-alt-model-v1']) {
    const hits = await embeddingsRepo.searchSimilar(
      filterProbeVector, { statuses: ['active'] }, 10, { provider: 'mock', model });
    check(`search pins model "${model}" only`,
      hits.length > 0 && hits.every((h) => h.model === model));
  }

  // --- 7. Backfill finds and fills gaps -------------------------------------------
  const missing = await embeddingsRepo.listMemoriesMissingEmbedding(
    { provider: 'mock', model: 'never-indexed-model' }, 100);
  check('backfill lookup finds memories lacking an embedding', missing.length >= 3);
  // Bounded run against the alt identity proves the mechanics (scan -> embed ->
  // report) without mass-rewriting the whole corpus in a validation script.
  const summary = await altService.backfill(3);
  check('backfill run is failure-free for the mock provider', summary.failed.length === 0);
  check('backfill scanned exactly its limit and embedded every gap',
    summary.scanned === 3 && summary.embedded + summary.current === summary.scanned);

  console.log(failures.length === 0 ? '\nEMBEDDING PERSISTENCE VALIDATION: ALL PASS'
    : `\nEMBEDDING PERSISTENCE VALIDATION: ${failures.length} FAILURE(S)`);
  if (failures.length > 0) process.exitCode = 1;
}

main()
  .catch((error: Error) => {
    console.error(`Embedding persistence validation crashed: ${error.message}`);
    process.exitCode = 1;
  })
  .finally(() => closePool());
