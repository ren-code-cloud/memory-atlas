/**
 * Produces read-only qualification recommendations for understood candidates.
 * Existing-memory lookup is bounded and canonical-only; the human remains authoritative.
 * Provider results are validated against submitted IDs and bounded before return.
 */
import type { MemoryAtlasStore } from '../ports';
import {
  QUALIFICATION_DECISIONS,
  type MemoryQualificationOutcome,
  type MemoryQualificationPort,
  type QualificationCandidate,
  type QualificationDecision,
  type QualificationEvaluation,
  type QualificationProposal,
  type QualificationRejection,
  type RelatedMemoryRef,
} from '../ports';
import { AI_CONFIDENCE_CEILING } from '../../../../src/domain';

export const QUALIFICATION_PROMPT_VERSION = 'gap5-qualification-v1';

/** Per-array bound for reusableKnowledge/evidence lists. */
export const QUALIFICATION_LIST_MAX_ITEMS = 12;
/** Per-candidate analysis-content bound (the composed knowledge statement). */
export const QUALIFICATION_CONTENT_MAX_CHARS = 2_000;
/** Prose bound for why. */
export const QUALIFICATION_WHY_MAX_CHARS = 600;
/** Bounded existing-knowledge lookup per candidate (existing lexical infra). */
export const QUALIFICATION_RELATED_LOOKUP_LIMIT = 3;

/** Frontend-parity tokenizer (mirrors the hybrid search service). */
function tokenize(text: string): string[] {
  const tokens: string[] = [];
  for (const token of text.toLowerCase().match(/[a-z0-9]+/g) ?? []) {
    if (token.length > 1) tokens.push(token);
  }
  return tokens;
}

export class MemoryQualificationService {
  constructor(private readonly evaluator: MemoryQualificationPort) {}

  /**
   * Qualifies ONE batch of understood candidates. Reads canonical memories
   * ONLY through the existing lexical lookup seam (read-only, active-only);
   * performs zero writes by construction.
   */
  async qualify(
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
  ): Promise<MemoryQualificationOutcome> {
    const startedAt = Date.now();
    if (candidates.length === 0) {
      return {
        evaluations: [],
        rejected: [],
        meta: {
          provider: this.evaluator.identity.provider,
          promptVersion: QUALIFICATION_PROMPT_VERSION,
          durationMs: Date.now() - startedAt,
        },
      };
    }

    // --- Existing-knowledge lookup (read-only; existing lexical infra) --------
    const enriched: QualificationCandidate[] = [];
    for (const candidate of candidates) {
      const relatedMemories = await lookupRelatedMemories(store, candidate.title, candidate.summary, candidate.projectId);
      enriched.push({
        candidateId: candidate.id,
        title: candidate.title,
        summary: candidate.summary,
        content: truncate(collapse(candidate.content), QUALIFICATION_CONTENT_MAX_CHARS),
        tags: [...candidate.tags],
        ...(candidate.projectId !== undefined ? { projectId: candidate.projectId } : {}),
        ...(candidate.sourceRecordIds !== undefined ? { sourceRecordIds: [...candidate.sourceRecordIds] } : {}),
        relatedMemories,
      });
    }

    const outcome = await this.evaluator.qualifyCandidates(enriched, {
      promptVersion: QUALIFICATION_PROMPT_VERSION,
    });

    const candidateIds = new Set(enriched.map((candidate) => candidate.candidateId));
    const relatedById = new Map(enriched.map((candidate) => [
      candidate.candidateId,
      candidate.relatedMemories.map((ref) => ref.memoryId),
    ]));
    const evaluations: QualificationEvaluation[] = [];
    const rejected: QualificationRejection[] = [];
    for (const proposal of outcome.proposals) {
      const built = this.buildEvaluation(proposal, candidateIds, relatedById);
      if (built.ok) evaluations.push(built.evaluation);
      else rejected.push(built.rejection);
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
    proposal: QualificationProposal,
    candidateIds: Set<string>,
    relatedById: Map<string, string[]>,
  ): { ok: true; evaluation: QualificationEvaluation } | { ok: false; rejection: QualificationRejection } {
    // --- R1: identity --------------------------------------------------------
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

    // --- R2: decision from the controlled set --------------------------------
    const decision = typeof proposal.decision === 'string'
      ? (QUALIFICATION_DECISIONS.find((entry) => entry === (proposal.decision as QualificationDecision)) ?? undefined)
      : undefined;
    if (!decision) {
      return {
        ok: false,
        rejection: {
          stage: 'schema',
          rule: 'decision-controlled',
          detail: `Unknown qualification decision "${String(proposal.decision)}"`,
          candidateId,
        },
      };
    }

    // --- R3: confidence clamped system-side ----------------------------------
    const confidence = typeof proposal.confidence === 'number' && Number.isFinite(proposal.confidence)
      ? Math.min(Math.max(proposal.confidence, 0), AI_CONFIDENCE_CEILING)
      : undefined;

    return {
      ok: true,
      evaluation: {
        candidateId,
        decision,
        why: boundedText(proposal.why, QUALIFICATION_WHY_MAX_CHARS),
        reusableKnowledge: boundedList(proposal.reusableKnowledge),
        evidence: boundedList(proposal.evidence),
        relatedMemoryIds: relatedById.get(candidateId) ?? [],
        ...(confidence !== undefined ? { confidence } : {}),
      },
    };
  }

  private meta(startedAt: number): MemoryQualificationOutcome['meta'] {
    return {
      provider: this.evaluator.identity.provider,
      promptVersion: QUALIFICATION_PROMPT_VERSION,
      durationMs: Date.now() - startedAt,
    };
  }
}

/** Read-only existing-knowledge lookup via the EXISTING lexical search seam. */
export async function lookupRelatedMemories(
  store: MemoryAtlasStore,
  title: string,
  summary: string,
  projectId?: string | null,
): Promise<RelatedMemoryRef[]> {
  const phrase = title.trim();
  const tokens = tokenize(`${title} ${summary}`);
  const hits = await store.memories.searchLexical(
    { phrase, tokens },
    // Existing-knowledge lookup is restricted to canonical corpus rows.
    { statuses: ['active'], corpus: 'canonical', ...(projectId !== undefined ? { projectId } : {}) },
    QUALIFICATION_RELATED_LOOKUP_LIMIT,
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
      summary: collapse(memory.summary).slice(0, 300),
    });
  }
  return refs;
}

// --- Shared deterministic helpers ---------------------------------------------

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
    .map((entry) => truncate(collapse(entry), QUALIFICATION_WHY_MAX_CHARS))
    .slice(0, QUALIFICATION_LIST_MAX_ITEMS);
}
