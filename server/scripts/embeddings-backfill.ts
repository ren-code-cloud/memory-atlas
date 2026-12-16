/**
 * Idempotent embedding backfill.
 * Default mode: selects approved memories missing an embedding for the
 * configured provider/model and indexes them synchronously — no queues, no
 * workers. `--stale` scans all memories and re-indexes each; indexMemory
 * short-circuits when the stored input hash matches and refreshes when the
 * embedding input changes.
 * `--dry-run` prints the pending target count without writing anything.
 * Run: pnpm run embeddings:backfill [-- --limit 200] [-- --stale] [-- --dry-run]
 */
import { getConfig } from '../src/infrastructure/database/connection';
import {
  createMemoryEmbeddingRepository,
  createPostgresStore,
} from '../src/infrastructure/database/repositories';
import { selectEmbeddingProvider } from '../src/infrastructure/llm/selectEmbeddingProvider';
import { MemoryEmbeddingService } from '../src/application/services/memoryEmbeddingService';

const limitArg = process.argv.indexOf('--limit');
const limit = limitArg !== -1 ? Number(process.argv[limitArg + 1]) : 500;
const stale = process.argv.includes('--stale');
const dryRun = process.argv.includes('--dry-run');

async function main(): Promise<void> {
  getConfig();
  const provider = selectEmbeddingProvider();
  const store = createPostgresStore();
  const repository = createMemoryEmbeddingRepository();
  const service = new MemoryEmbeddingService(store, repository, provider);
  console.log(
    `Backfilling embeddings for provider=${provider.identity.provider} model=${provider.identity.model} ` +
    `(limit ${limit}${stale ? ', stale-aware' : ''}${dryRun ? ', dry-run' : ''})`,
  );
  if (dryRun) {
    // Read-only preview: count pending targets without embedding anything.
    const missing = await repository.listMemoriesMissingEmbedding(
      { provider: provider.identity.provider, model: provider.identity.model },
      limit,
    );
    console.log(`dry-run: missing=${missing.length} (no writes performed)`);
    return;
  }
  const summary = await service.backfill(limit, stale ? 'stale' : 'missing',
    (processed, total) => console.log(`progress: ${processed}/${total}`));
  console.log(
    `scanned=${summary.scanned} embedded=${summary.embedded} current=${summary.current} failed=${summary.failed.length}`,
  );
  for (const failure of summary.failed) {
    // Ids + failure kinds only; never inputs or vectors.
    console.warn(`failed memory=${failure.memoryId} reason=${failure.reason}`);
  }
  const remaining = await repository.listMemoriesMissingEmbedding(
    { provider: provider.identity.provider, model: provider.identity.model },
    1,
  );
  console.log(`remaining=${remaining.length === 0 ? 0 : '1+'}`);
  if (summary.failed.length > 0) process.exitCode = 1;
}

main()
  .catch((error: Error) => {
    console.error(`Backfill failed: ${error.message}`);
    process.exitCode = 1;
  });
