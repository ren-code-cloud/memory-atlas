/**
 * PHASE 14 REMEDIATION (G1) — bridges the Phase 12 hybrid ranker into the
 * context-compile retrieval seam.
 *
 * WHY THIS EXISTS: the compile path previously consumed the semantic-only
 * retrieval service, so agent context delivery could not benefit from the
 * existing lexical/hybrid ranking intelligence (exact-title recall, the
 * documented hybrid formula, the similarity floor). This adapter reuses the
 * EXISTING MemoryHybridSearchService behind the SAME ContextMemorySource
 * port — no new retrieval system, no LLM, no governance change:
 *   - statuses/corpus/scope/project validation stays inside the hybrid service
 *     (identical contracts, still applied BEFORE the compiler selects);
 *   - `score`/`matchType` ride along as additive optional fields on
 *     MemorySearchResult so the compiler can rank deterministically;
 *   - `similarity` remains the semantic evidence and stays untouched; lexical
 *     -only hits carry no similarity (0) and are ranked by their hybrid score.
 */
import type { ContextMemorySource, MemoryAtlasStore } from '../ports';
import type {
  MemorySearchOutcome,
  MemorySearchRequest,
  MemoryRetrievalService,
} from './memoryRetrievalService';
import { MemoryHybridSearchService, type HybridSearchConfig } from './memoryHybridSearchService';

export class HybridContextMemorySource implements ContextMemorySource {
  private readonly hybrid: MemoryHybridSearchService;

  constructor(
    store: MemoryAtlasStore,
    retrieval: MemoryRetrievalService,
    config: HybridSearchConfig,
  ) {
    this.hybrid = new MemoryHybridSearchService(store, retrieval, config);
  }

  async search(request: MemorySearchRequest): Promise<MemorySearchOutcome> {
    const outcome = await this.hybrid.search(request);
    return {
      query: outcome.query,
      results: outcome.results.map((hit) => ({
        memory: hit.memory,
        similarity: hit.similarity ?? 0,
        embedding: hit.embedding ?? {
          provider: outcome.meta.provider,
          model: outcome.meta.model,
        },
        score: hit.score,
        matchType: hit.matchType,
      })),
      meta: {
        count: outcome.meta.count,
        // Semantic candidates are the embedded subset the hybrid ranker saw.
        embeddedMemories: outcome.meta.semanticCandidates,
        provider: outcome.meta.provider,
        model: outcome.meta.model,
        durationMs: outcome.meta.durationMs,
      },
    };
  }
}
