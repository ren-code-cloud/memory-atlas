/** Derives and persists vectors for approved Memory without changing Memory state. */
import type {
  EmbeddingPort,
  EmbeddingRunMeta,
  MemoryAtlasStore,
  MemoryEmbeddingRecord,
  MemoryEmbeddingRepository,
} from '../ports';
import {
  EMBEDDING_DIMENSION,
  buildMemoryEmbeddingText,
  hashEmbeddingInput,
  l2Normalize,
} from './embeddingInput';
import { EmbeddingProviderError, NotFoundError } from '../errors';

export interface MemoryIndexOutcome {
  memoryId: string;
  /** 'current': the stored embedding already matches the current input. */
  status: 'embedded' | 'current';
  meta: EmbeddingRunMeta;
}

export interface BackfillSummary {
  scanned: number;
  embedded: number;
  current: number;
  failed: Array<{ memoryId: string; reason: string }>;
}

/** Small batches keep Ollama requests bounded while avoiding one HTTP round trip per Memory. */
const BACKFILL_BATCH_SIZE = 16;

export class MemoryEmbeddingService {
  constructor(
    private readonly store: MemoryAtlasStore,
    private readonly embeddings: MemoryEmbeddingRepository,
    private readonly provider: EmbeddingPort,
  ) {}

  /** Provider/model identity of the configured representation. */
  get identity(): { provider: string; model: string } {
    return this.provider.identity;
  }

  /**
   * Indexes one approved Memory for the configured provider/model. Safe to
   * repeat: identical input reuses the stored row without a provider call;
   * changed input refreshes it in place.
   *
   * Throws EmbeddingProviderError on provider failure — callers decide retry/
   * tolerance policy. Canonical Memory is untouched either way.
   */
  async indexMemory(memoryId: string): Promise<MemoryIndexOutcome> {
    const memory = await this.store.memories.getById(memoryId);
    if (!memory) throw new NotFoundError('Memory', memoryId);

    const { provider, model } = this.provider.identity;
    const text = buildMemoryEmbeddingText(memory);
    const inputHash = hashEmbeddingInput(model, text);

    const existing = await this.embeddings.findByIdentity(memoryId, provider, model);
    if (existing && existing.inputHash === inputHash && existing.dimensions === EMBEDDING_DIMENSION) {
      return {
        memoryId,
        status: 'current',
        meta: {
          provider, model, dimensions: EMBEDDING_DIMENSION,
          durationMs: 0, normalized: true,
        },
      };
    }

    const startedAt = Date.now();
    const result = await this.provider.embed({ inputs: [text] });
    if (result.vectors.length !== 1) {
      throw new EmbeddingProviderError(
        'malformed',
        `provider returned ${result.vectors.length} vectors for one input`,
        provider,
      );
    }
    const vector = l2Normalize(result.vectors[0], EMBEDDING_DIMENSION, provider);

    const record: MemoryEmbeddingRecord = {
      memoryId,
      provider,
      model,
      dimensions: EMBEDDING_DIMENSION,
      vector,
      inputHash,
      embeddedAt: new Date().toISOString(),
    };
    await this.embeddings.upsert(record);

    return {
      memoryId,
      status: 'embedded',
      meta: {
        ...this.provider.identity,
        dimensions: EMBEDDING_DIMENSION,
        durationMs: Date.now() - startedAt,
        normalized: true,
      },
    };
  }

  /**
   * Idempotent backfill. Default mode 'missing': embeds memories that lack a
   * row for the configured provider/model. Stale mode scans all memories and
   * input_hash still matches ('current') and refreshes in place when the
   * embedding input changed (representation upgrade or content edit). One-shot
   * and synchronous by design — no queues or workers. Per-memory provider
   * failures are reported, not fatal to the run.
   */
  async backfill(
    limit: number,
    mode: 'missing' | 'stale' = 'missing',
    onProgress?: (processed: number, total: number) => void,
  ): Promise<BackfillSummary> {
    const { provider, model } = this.provider.identity;
    const memoryIds = mode === 'stale'
      ? await this.embeddings.listAllMemoryIds(limit)
      : await this.embeddings.listMemoriesMissingEmbedding({ provider, model }, limit);
    const summary: BackfillSummary = { scanned: memoryIds.length, embedded: 0, current: 0, failed: [] };

    for (let offset = 0; offset < memoryIds.length; offset += BACKFILL_BATCH_SIZE) {
      const batchIds = memoryIds.slice(offset, offset + BACKFILL_BATCH_SIZE);      const memories = await this.store.memories.getByIds(batchIds);
      const byId = new Map(memories.map((memory) => [memory.id, memory]));
      const pending: Array<{ memoryId: string; text: string; inputHash: string }> = [];

      for (const memoryId of batchIds) {
        const memory = byId.get(memoryId);
        if (!memory) {
          summary.failed.push({ memoryId, reason: 'Memory not found' });
          continue;
        }
        const text = buildMemoryEmbeddingText(memory);
        const inputHash = hashEmbeddingInput(model, text);
        try {
          const existing = await this.embeddings.findByIdentity(memoryId, provider, model);
          if (existing && existing.inputHash === inputHash && existing.dimensions === EMBEDDING_DIMENSION) {
            summary.current += 1;
            continue;
          }
          pending.push({ memoryId, text, inputHash });
        } catch (error) {
          summary.failed.push({ memoryId, reason: describe(error) });
        }
      }

      if (pending.length === 0) {
        onProgress?.(Math.min(offset + BACKFILL_BATCH_SIZE, memoryIds.length), memoryIds.length);
        continue;
      }

      try {
        const result = await this.provider.embed({ inputs: pending.map((entry) => entry.text) });
        if (result.vectors.length !== pending.length) {
          throw new EmbeddingProviderError(
            'malformed',
            `provider returned ${result.vectors.length} vectors for ${pending.length} memories`,
            provider,
          );
        }
        for (const [index, entry] of pending.entries()) {
          try {
            const record: MemoryEmbeddingRecord = {
              memoryId: entry.memoryId,
              provider,
              model,
              dimensions: EMBEDDING_DIMENSION,
              vector: l2Normalize(result.vectors[index], EMBEDDING_DIMENSION, provider),
              inputHash: entry.inputHash,
              embeddedAt: new Date().toISOString(),
            };
            await this.embeddings.upsert(record);
            summary.embedded += 1;
          } catch (error) {
            summary.failed.push({ memoryId: entry.memoryId, reason: describe(error) });
          }
        }
      } catch (error) {
        // A failed batch is reported per Memory so operators can retry with the same missing-only command.
        for (const entry of pending) {
          summary.failed.push({ memoryId: entry.memoryId, reason: describe(error) });
        }
      }
      onProgress?.(Math.min(offset + BACKFILL_BATCH_SIZE, memoryIds.length), memoryIds.length);
    }
    return summary;
  }
}

function describe(error: unknown): string {
  if (error instanceof EmbeddingProviderError) return `${error.kind}: ${error.message}`;
  return (error as Error).message ?? 'unknown error';
}
