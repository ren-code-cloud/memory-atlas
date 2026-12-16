/** Performs read-only semantic retrieval over approved Memory. */
import {
  MEMORY_SCOPES,
  MEMORY_STATUSES,
  MEMORY_TYPES,
  normalizeTag,
  type Memory,
} from '../../../../src/domain';
import type {
  EmbeddingPort,
  MemoryAtlasStore,
  MemoryEmbeddingRepository,
} from '../ports';
import { EmbeddingProviderError, NotFoundError, ValidationError } from '../errors';
import {
  EMBEDDING_DIMENSION,
  MAX_QUERY_LENGTH,
  buildQueryEmbeddingText,
  l2Normalize,
} from './embeddingInput';

export const DEFAULT_SEARCH_LIMIT = 5;
export const MAX_SEARCH_LIMIT = 50;

export interface MemorySearchRequest {
  /** REQUIRED, non-blank after trim, ≤ MAX_QUERY_LENGTH. */
  query: string;
  limit?: number;
  /** Default ['active']; explicit opt-in required for any other status. */
  statuses?: Memory['status'][];
  /** Absent = any project; null = global memories only. */
  projectId?: string | null;
  scope?: Memory['scope'];
  type?: Memory['type'];
  tag?: string;
  /**
   * Corpus eligibility: 'canonical' (production default), 'fixture' (test
   * tooling), or 'all' (explicit override).
   */
  corpus?: 'canonical' | 'fixture' | 'all';
}

export interface MemorySearchResult {
  memory: Memory;
  /** similarity = 1 − cosine distance ∈ [−1..1]. NOT confidence/probability. */
  similarity: number;
  embedding: { provider: string; model: string };
  /**
   * OPTIONAL final relevance score from a richer retrieval leg (e.g. the
   * Phase 12 hybrid ranker). Present only when the configured source supplies
   * it; absent means "similarity is the only evidence". NOT confidence.
   */
  score?: number;
  /**
   * OPTIONAL match classification mirroring the hybrid ranker's vocabulary
   * ('exact' | 'lexical' | 'semantic' | 'hybrid'); present only when supplied.
   */
  matchType?: 'exact' | 'lexical' | 'semantic' | 'hybrid';
}

export interface MemorySearchOutcome {
  query: string;
  results: MemorySearchResult[];
  meta: {
    count: number;
    embeddedMemories: number;
    provider: string;
    model: string;
    durationMs: number;
  };
}

export class MemoryRetrievalService {
  constructor(
    private readonly store: MemoryAtlasStore,
    private readonly embeddings: MemoryEmbeddingRepository,
    private readonly provider: EmbeddingPort,
  ) {}

  /** Returns the configured provider/model identity. */
  providerIdentity(): { provider: string; model: string } {
    return this.provider.identity;
  }

  async search(request: MemorySearchRequest): Promise<MemorySearchOutcome> {
    const startedAt = Date.now();
    const { provider, model } = this.provider.identity;

    // --- Request validation -------------------------------------------------
    const query = buildQueryEmbeddingText(typeof request?.query === 'string' ? request.query : '');
    if (query.length === 0) throw new ValidationError('query must be a non-empty string');
    if (query.length > MAX_QUERY_LENGTH) {
      throw new ValidationError(`query exceeds ${MAX_QUERY_LENGTH} characters`);
    }
    const limit = this.validateLimit(request.limit);
    const statuses = this.validateStatuses(request.statuses);
    if (request.scope !== undefined && !MEMORY_SCOPES.includes(request.scope)) {
      throw new ValidationError(`Unknown scope "${String(request.scope)}"`);
    }
    if (request.type !== undefined && !MEMORY_TYPES.includes(request.type)) {
      throw new ValidationError(`Unknown memory type "${String(request.type)}"`);
    }
    const tag = request.tag === undefined ? undefined : normalizeTag(request.tag);
    const corpus = this.validateCorpus(request.corpus);

    // Unknown projectId is a 404 (consistent with GET /api/projects/:id);
    // malformed UUIDs surface at the SQL boundary as 400 malformed_identifier.
    if (typeof request.projectId === 'string') {
      const project = await this.store.projects.getById(request.projectId);
      if (!project) throw new NotFoundError('Project', request.projectId);
    }

    // --- Query embedding ----------------------------------------------------
    const embedding = await this.provider.embed({ inputs: [query] });
    if (embedding.vectors.length !== 1) {
      throw new EmbeddingProviderError(
        'malformed',
        `provider returned ${embedding.vectors.length} vectors for one query`,
        provider,
      );
    }
    const vector = l2Normalize(embedding.vectors[0], EMBEDDING_DIMENSION, provider);

    // --- Ranked retrieval with SQL pushdown ---------------------------------
    const hits = await this.embeddings.searchSimilar(
      vector,
      { statuses, projectId: request.projectId, scope: request.scope, type: request.type, tag,
        ...(corpus !== undefined ? { corpus } : {}) },
      limit,
      { provider, model },
    );

    const results: MemorySearchResult[] = [];
    for (const hit of hits) {
      const memory = await this.store.memories.getById(hit.memoryId);
      if (!memory) continue; // deleted between search and hydration; never fabricate
      results.push({
        memory,
        similarity: hit.similarity,
        embedding: { provider: hit.provider, model: hit.model },
      });
    }

    const stats = await this.embeddings.getStats({ provider, model });
    return {
      query: request.query,
      results,
      meta: {
        count: results.length,
        embeddedMemories: stats.embeddedMemories,
        provider,
        model,
        durationMs: Date.now() - startedAt,
      },
    };
  }

  private validateCorpus(corpus: unknown): 'canonical' | 'fixture' | 'all' {
    if (corpus === undefined) return 'canonical';
    if (corpus !== 'canonical' && corpus !== 'fixture' && corpus !== 'all') {
      throw new ValidationError(`Unknown corpus "${String(corpus)}"`);
    }
    return corpus;
  }

  private validateLimit(raw: number | undefined): number {
    if (raw === undefined) return DEFAULT_SEARCH_LIMIT;
    if (!Number.isInteger(raw) || raw < 1 || raw > MAX_SEARCH_LIMIT) {
      throw new ValidationError(`limit must be an integer between 1 and ${MAX_SEARCH_LIMIT}`);
    }
    return raw;
  }

  private validateStatuses(statuses: Memory['status'][] | undefined): Memory['status'][] {
    if (statuses === undefined) return ['active'];
    if (!Array.isArray(statuses) || statuses.length === 0) {
      throw new ValidationError('statuses must be a non-empty array when provided');
    }
    for (const status of statuses) {
      if (!MEMORY_STATUSES.includes(status)) {
        throw new ValidationError(`Unknown status "${String(status)}"`);
      }
    }
    return statuses;
  }
}
