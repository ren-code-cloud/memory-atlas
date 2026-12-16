/** Combines bounded lexical and semantic retrieval without writes. */
import type { Memory } from '../../../../src/domain';
import {
  MEMORY_SCOPES,
  MEMORY_STATUSES,
  MEMORY_TYPES,
  normalizeTag,
} from '../../../../src/domain';
import { buildMemoryEmbeddingText, MAX_QUERY_LENGTH } from './embeddingInput';
import {
  MAX_SEARCH_LIMIT,
  MemoryRetrievalService,
  type MemorySearchOutcome,
  type MemorySearchRequest,
} from './memoryRetrievalService';
import { EmbeddingProviderError, NotFoundError, ValidationError } from '../errors';
import type {
  EmbeddingSearchFilter,
  MemoryAtlasStore,
} from '../ports';

/** Candidates fetched per leg before merging (bounded windows, never full corpus). */
export const LEXICAL_CANDIDATE_LIMIT = 24;

export interface HybridSearchConfig {
  /** Minimum similarity for semantic-only candidates. */
  minSimilarity: number;
}

export const DEFAULT_MIN_SIMILARITY = 0.3;

export function hybridSearchConfigFromEnv(env: NodeJS.ProcessEnv = process.env): HybridSearchConfig {
  const raw = env.SEARCH_MIN_SIMILARITY;
  const parsed = raw === undefined || raw === '' ? NaN : Number(raw);
  return {
    minSimilarity: Number.isFinite(parsed) && parsed >= 0 && parsed <= 1
      ? parsed
      : DEFAULT_MIN_SIMILARITY,
  };
}

export type SearchMatchType = 'exact' | 'lexical' | 'semantic' | 'hybrid';

export interface HybridSearchResult {
  memory: Memory;
  /** Final hybrid score after the documented formula. NOT a probability. */
  score: number;
  matchType: SearchMatchType;
  /** Present only when semantic evidence contributed to this result. */
  similarity?: number;
  /** Present only when semantic evidence contributed to this result. */
  embedding?: { provider: string; model: string };
  /** Identical-composite twins suppressed from THIS result's candidate window. */
  duplicateResultsCollapsed: number;
}

export interface HybridSearchOutcome {
  query: string;
  results: HybridSearchResult[];
  meta: {
    count: number;
    lexicalCandidates: number;
    semanticCandidates: number;
    duplicatesCollapsed: number;
    minSimilarityFloor: number;
    provider: string;
    model: string;
    durationMs: number;
  };
}

interface Candidate {
  memory: Memory;
  score: number;
  lexScore: number;
  exactTitle: boolean;
  semSim?: number;
  embedding?: { provider: string; model: string };
}

export class MemoryHybridSearchService {
  constructor(
    private readonly store: MemoryAtlasStore,
    private readonly retrieval: MemoryRetrievalService,
    private readonly config: HybridSearchConfig,
  ) {}

  async search(request: MemorySearchRequest): Promise<HybridSearchOutcome> {
    const startedAt = Date.now();
    const { provider, model } = this.retrieval.providerIdentity();

    // Validate the request before querying either retrieval leg.
    const rawQuery = typeof request?.query === 'string' ? request.query.trim() : '';
    if (rawQuery.length === 0) throw new ValidationError('query must be a non-empty string');
    if (rawQuery.length > MAX_QUERY_LENGTH) {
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
    if (request.corpus !== undefined &&
        request.corpus !== 'canonical' && request.corpus !== 'fixture' && request.corpus !== 'all') {
      throw new ValidationError(`Unknown corpus "${String(request.corpus)}"`);
    }
    if (typeof request.projectId === 'string') {
      const project = await this.store.projects.getById(request.projectId);
      if (!project) throw new NotFoundError('Project', request.projectId);
    }

    const corpus = request.corpus ?? 'canonical';
    const filter: EmbeddingSearchFilter = {
      statuses,
      projectId: request.projectId,
      scope: request.scope,
      type: request.type,
      tag,
      corpus,
    };

    // --- Candidate generation ------------------------------------------------
    const tokens = tokenize(rawQuery);
    const lexicalHits = await this.store.memories.searchLexical(
      { phrase: rawQuery, tokens },
      filter,
      LEXICAL_CANDIDATE_LIMIT,
    );

    let semanticOutcome: MemorySearchOutcome | null = null;
    try {
      semanticOutcome = await this.retrieval.search({
        query: rawQuery,
        limit: Math.min(MAX_SEARCH_LIMIT, Math.max(limit * 2, 8)),
        statuses,
        projectId: request.projectId,
        scope: request.scope,
        type: request.type,
        tag,
        corpus,
      });
    } catch (error) {
      if (error instanceof EmbeddingProviderError) throw error;
      throw error;
    }

    // --- Hydration: exactly once per unique candidate id ---------------------
    const memoriesById = new Map<string, Memory>();
    for (const result of semanticOutcome?.results ?? []) {
      memoriesById.set(result.memory.id, result.memory);
    }
    const semanticIds = new Set(memoriesById.keys());
    const lexicalOnlyIds = lexicalHits.map((hit) => hit.memoryId).filter((id) => !semanticIds.has(id));
    for (const memory of await this.store.memories.getByIds(lexicalOnlyIds)) {
      memoriesById.set(memory.id, memory);
    }

    // --- Merge & score --------------------------------------------------------
    const floor = this.config.minSimilarity;
    const candidatesById = new Map<string, Candidate>();
    for (const hit of lexicalHits) {
      const memory = memoriesById.get(hit.memoryId);
      if (!memory) continue;
      candidatesById.set(hit.memoryId, {
        memory,
        score: 0,
        lexScore: hit.score,
        exactTitle: hit.exactTitle,
      });
    }
    for (const result of semanticOutcome?.results ?? []) {
      const existing = candidatesById.get(result.memory.id);
      if (existing) {
        existing.semSim = result.similarity;
        existing.embedding = result.embedding;
      } else if (result.similarity >= floor) {
        candidatesById.set(result.memory.id, {
          memory: result.memory,
          score: 0,
          lexScore: 0,
          exactTitle: false,
          semSim: result.similarity,
          embedding: result.embedding,
        });
      }
    }

    const candidates = [...candidatesById.values()];
    for (const candidate of candidates) {
      const lexNorm = Math.min(1, candidate.lexScore / EXACT_TITLE_SCORE);
      const semanticEvidence = candidate.semSim !== undefined && candidate.semSim >= floor
        ? candidate.semSim
        : 0;
      candidate.score = candidate.lexScore > 0
        ? 0.7 * lexNorm + 0.3 * semanticEvidence
        : semanticEvidence;
    }

    // --- Deterministic order, then duplicate-family collapse ------------------
    candidates.sort((a, b) =>
      b.score - a.score ||
      recency(b.memory).localeCompare(recency(a.memory)) ||
      a.memory.id.localeCompare(b.memory.id),
    );

    const seenComposites = new Map<string, number>(); // composite -> representative index
    const collapsed: Array<{ candidate: Candidate; duplicatesCollapsed: number }> = [];
    let duplicatesCollapsed = 0;
    for (const candidate of candidates) {
      const composite = buildMemoryEmbeddingText(candidate.memory);
      const representativeIndex = seenComposites.get(composite);
      if (representativeIndex === undefined) {
        seenComposites.set(composite, collapsed.length);
        collapsed.push({ candidate, duplicatesCollapsed: 0 });
      } else {
        collapsed[representativeIndex].duplicatesCollapsed += 1;
        duplicatesCollapsed += 1;
      }
    }

    const results = collapsed.slice(0, limit).map(({ candidate, duplicatesCollapsed: twins }) => {
      // Semantic evidence is echoed ONLY when it actually contributed
      // (≥ floor) — sub-floor similarities stay invisible to consumers.
      const contributedSemantic =
        candidate.semSim !== undefined && candidate.semSim >= floor;
      return {
        memory: candidate.memory,
        score: round6(candidate.score),
        matchType: matchTypeOf(candidate, floor),
        ...(contributedSemantic
          ? { similarity: round6(candidate.semSim!), embedding: candidate.embedding }
          : {}),
        duplicateResultsCollapsed: twins,
      };
    });

    return {
      query: request.query,
      results,
      meta: {
        count: results.length,
        lexicalCandidates: lexicalHits.length,
        semanticCandidates: semanticOutcome?.results.length ?? 0,
        duplicatesCollapsed,
        minSimilarityFloor: floor,
        provider,
        model,
        durationMs: Date.now() - startedAt,
      },
    };
  }

  private validateLimit(raw: number | undefined): number {
    if (raw === undefined) return DEFAULT_HYBRID_LIMIT;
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

// --- Formula constants -------------------------------------------------------
const EXACT_TITLE_SCORE = 40;
const DEFAULT_HYBRID_LIMIT = 5;

function matchTypeOf(candidate: Candidate, floor: number): SearchMatchType {
  const hasSemantic = candidate.semSim !== undefined && candidate.semSim >= floor;
  if (candidate.exactTitle) return 'exact';
  if (candidate.lexScore > 0 && hasSemantic) return 'hybrid';
  if (candidate.lexScore > 0) return 'lexical';
  return 'semantic';
}

/** Frontend-parity tokenizer: lowercase alphanumerics, length > 1. */
function tokenize(query: string): string[] {
  const tokens: string[] = [];
  for (const token of query.toLowerCase().split(/[^a-z0-9]+/)) {
    if (token.length > 1) tokens.push(token);
  }
  return tokens;
}

function recency(memory: Memory): string {
  return memory.knowledgeEffectiveAt ?? memory.createdAt;
}

function round6(value: number): number {
  return Math.round(value * 1_000_000) / 1_000_000;
}
