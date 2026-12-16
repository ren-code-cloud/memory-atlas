/**
 * Produces read-only relationship recommendations against canonical Memory.
 * Provider results are validated against system-derived related IDs and bounded.
 * Recommendations never mutate, merge, invalidate, or affect retrieval/delivery.
 */
import type {
  MemoryAtlasStore,
  RelatedMemoryRef,
  RelationshipAnalysisCandidate,
  RelationshipEvaluation,
  RelationshipEvaluationEntry,
  RelationshipKind,
  MemoryRelationshipOutcome,
  MemoryRelationshipPort,
  RelationshipProposal,
  RelationshipProposalEntry,
  RelationshipRejection,
} from '../ports';
import { RELATIONSHIP_ANALYSES } from '../ports';
import { AI_CONFIDENCE_CEILING } from '../../../../src/domain';

export const RELATIONSHIP_PROMPT_VERSION = 'phase8-relationships-v1';

/** Bounded canonical lookup per candidate. */
export const RELATIONSHIP_LOOKUP_LIMIT = 5;
/** Per-array bound for evidence lists. */
export const RELATIONSHIP_LIST_MAX_ITEMS = 12;
/** Per-candidate analysis-content bound. */
export const RELATIONSHIP_CONTENT_MAX_CHARS = 2_000;
/** Prose bound for why (candidate-level and entry-level). */
export const RELATIONSHIP_WHY_MAX_CHARS = 600;

/** Frontend-parity tokenizer (mirrors the hybrid search service). */
export function tokenize(text: string): string[] {
  const tokens: string[] = [];
  for (const token of text.toLowerCase().match(/[a-z0-9]+/g) ?? []) {
    if (token.length > 1) tokens.push(token);
  }
  return tokens;
}

/** Bounded canonical lookup via the existing lexical seam. */
export async function lookupCanonicalRelated(
  store: MemoryAtlasStore,
  title: string,
  summary: string,
  projectId?: string | null,
): Promise<RelatedMemoryRef[]> {
  const phrase = title.trim();
  const tokens = tokenize(`${title} ${summary}`);
  const hits = await store.memories.searchLexical(
    { phrase, tokens },
    { statuses: ['active'], corpus: 'canonical', ...(projectId !== undefined ? { projectId } : {}) },
    RELATIONSHIP_LOOKUP_LIMIT,
  );
  if (hits.length === 0) return [];
  const memories = await store.memories.getByIds(hits.map((hit) => hit.memoryId));
  const byId = new Map(memories.map((memory) => [memory.id, memory]));
  const refs: RelatedMemoryRef[] = [];
  for (const hit of hits) {
    const memory = byId.get(hit.memoryId);
    if (!memory) continue;
    refs.push({
      memoryId: memory.id,
      title: memory.title,
      summary: memory.summary.replace(/\s+/g, ' ').trim().slice(0, 300),
    });
  }
  return refs;
}

export class MemoryRelationshipService {
  constructor(private readonly analyzer: MemoryRelationshipPort) {}

  /**
   * Analyzes ONE batch of understood candidates against the CANONICAL corpus.
   * Reads canonical memories ONLY through the bounded lexical lookup
   * (read-only, active + canonical); performs zero writes by construction.
   */
  async analyze(
    store: MemoryAtlasStore,
    candidates: Array<{
      id: string;
      title: string;
      summary: string;
      content: string;
      tags: string[];
      projectId?: string | null;
      sourceRecordIds?: string[];
    }>,
  ): Promise<MemoryRelationshipOutcome> {
    const startedAt = Date.now();
    if (candidates.length === 0) {
      return {
        evaluations: [],
        rejected: [],
        meta: {
          provider: this.analyzer.identity.provider,
          promptVersion: RELATIONSHIP_PROMPT_VERSION,
          durationMs: Date.now() - startedAt,
        },
      };
    }

    // --- Bounded canonical lookup ---
    const enriched: RelationshipAnalysisCandidate[] = [];
    for (const candidate of candidates) {
      const relatedMemories = await lookupCanonicalRelated(store, candidate.title, candidate.summary, candidate.projectId);
      enriched.push({
        candidateId: candidate.id,
        title: candidate.title,
        summary: candidate.summary,
        content: truncate(collapse(candidate.content), RELATIONSHIP_CONTENT_MAX_CHARS),
        tags: [...candidate.tags],
        ...(candidate.projectId !== undefined ? { projectId: candidate.projectId } : {}),
        ...(candidate.sourceRecordIds !== undefined ? { sourceRecordIds: [...candidate.sourceRecordIds] } : {}),
        relatedMemories,
      });
    }

    const outcome = await this.analyzer.analyzeRelationships(enriched, {
      promptVersion: RELATIONSHIP_PROMPT_VERSION,
    });

    const candidateIds = new Set(enriched.map((candidate) => candidate.candidateId));
    const relatedIdsByCandidate = new Map(enriched.map((candidate) => [
      candidate.candidateId,
      new Set(candidate.relatedMemories.map((ref) => ref.memoryId)),
    ]));
    const evaluations: RelationshipEvaluation[] = [];
    const rejected: RelationshipRejection[] = [];
    for (const proposal of outcome.proposals) {
      const built = this.buildEvaluation(proposal, candidateIds, relatedIdsByCandidate);
      if (built.ok) {
        evaluations.push(built.evaluation);
        rejected.push(...built.rejections);
      } else {
        rejected.push(built.rejection);
      }
    }

    return {
      evaluations,
      rejected,
      meta: {
        ...this.meta(startedAt),
        provider: outcome.meta.provider,
        ...(outcome.meta.model !== undefined ? { model: outcome.meta.model } : {}),
      },
    };
  }

  private buildEvaluation(
    proposal: RelationshipProposal,
    candidateIds: Set<string>,
    relatedIdsByCandidate: Map<string, Set<string>>,
  ): { ok: true; evaluation: RelationshipEvaluation; rejections: RelationshipRejection[] } | { ok: false; rejection: RelationshipRejection } {
    // --- R1: candidate identity ----------------------------------------------
    const candidateId = typeof proposal.candidateId === 'string' ? proposal.candidateId : undefined;
    if (!candidateId || !candidateIds.has(candidateId)) {
      return {
        ok: false,
        rejection: {
          stage: 'schema',
          rule: 'unknown-candidate',
          detail: 'candidateId must be one of the submitted candidates',
          ...(candidateId !== undefined ? { candidateId } : {}),
        },
      };
    }

    const allowedRelated = relatedIdsByCandidate.get(candidateId) ?? new Set<string>();

    // --- R2: relationships must reference SYSTEM-LOOKUP memories only ---------
    const relationships: RelationshipEvaluationEntry[] = [];
    const rejections: RelationshipRejection[] = [];
    const rawEntries = Array.isArray(proposal.relationships) ? proposal.relationships : [];
    for (const raw of rawEntries) {
      if (typeof raw !== 'object' || raw === null || Array.isArray(raw)) {
        rejections.push({
          stage: 'schema',
          rule: 'malformed-entry',
          detail: 'relationship entry must be an object',
          candidateId,
        });
        continue;
      }
      const entry = raw as RelationshipProposalEntry;
      const relatedMemoryId = typeof entry.relatedMemoryId === 'string' ? entry.relatedMemoryId : undefined;
      if (!relatedMemoryId || !allowedRelated.has(relatedMemoryId)) {
        rejections.push({
          stage: 'schema',
          rule: 'unknown-related-memory',
          detail: 'relatedMemoryId must be one of the system-lookup related memories',
          candidateId,
          ...(relatedMemoryId !== undefined ? { relatedMemoryId } : {}),
        });
        continue;
      }
      const relationship = typeof entry.relationship === 'string'
        ? (RELATIONSHIP_ANALYSES.find((kind) => kind === (entry.relationship as RelationshipKind)) ?? undefined)
        : undefined;
      if (!relationship) {
        rejections.push({
          stage: 'schema',
          rule: 'relationship-controlled',
          detail: `Unknown relationship "${String(entry.relationship)}"`,
          candidateId,
          relatedMemoryId,
        });
        continue;
      }
      const confidence = typeof entry.confidence === 'number' && Number.isFinite(entry.confidence)
        ? Math.min(Math.max(entry.confidence, 0), AI_CONFIDENCE_CEILING)
        : undefined;
      relationships.push({
        relatedMemoryId,
        relationship,
        why: boundedText(entry.why, RELATIONSHIP_WHY_MAX_CHARS),
        evidence: boundedList(entry.evidence),
        ...(confidence !== undefined ? { confidence } : {}),
      });
    }

    return {
      ok: true,
      evaluation: {
        candidateId,
        why: boundedText(proposal.why, RELATIONSHIP_WHY_MAX_CHARS),
        relationships,
        confidence: clampConfidence(proposal.confidence),
      },
      rejections,
    };
  }

  private meta(startedAt: number): MemoryRelationshipOutcome['meta'] {
    return {
      provider: this.analyzer.identity.provider,
      promptVersion: RELATIONSHIP_PROMPT_VERSION,
      durationMs: Date.now() - startedAt,
    };
  }
}

// --- Shared deterministic helpers ----------------------------------------------

function collapse(value: string): string {
  return value.replace(/\s+/g, ' ').trim();
}

function truncate(text: string, limit: number): string {
  return text.length <= limit ? text : `${text.slice(0, limit)}…`;
}

function boundedText(value: unknown, limit: number): string | undefined {
  if (typeof value !== 'string' || value.trim().length === 0) return undefined;
  return truncate(collapse(value), limit);
}

function boundedList(value: unknown): string[] {
  if (!Array.isArray(value)) return [];
  return value
    .filter((entry): entry is string => typeof entry === 'string' && entry.trim().length > 0)
    .map((entry) => truncate(collapse(entry), RELATIONSHIP_WHY_MAX_CHARS))
    .slice(0, RELATIONSHIP_LIST_MAX_ITEMS);
}

function clampConfidence(value: unknown): number | undefined {
  if (typeof value !== 'number' || !Number.isFinite(value)) return undefined;
  return Math.min(Math.max(value, 0), AI_CONFIDENCE_CEILING);
}
