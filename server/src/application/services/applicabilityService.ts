/**
 * Evaluates approved Memory against a current requirement.
 * Analysis is read-only and advisory; it never creates, mutates, or ranks Memory.
 * Provider results are validated against submitted IDs and bounded before return.
 */
import type { Memory } from '../../../../src/domain';
import {
  AI_CONFIDENCE_CEILING,
} from '../../../../src/domain';
import {
  APPLICABILITY_STATUSES,
  type ApplicabilityCandidate,
  type ApplicabilityEvaluation,
  type ApplicabilityOutcome,
  type ApplicabilityPort,
  type ApplicabilityProposal,
  type ApplicabilityRejection,
  type ApplicabilityStatus,
} from '../ports';
import { ValidationError } from '../errors';

export const APPLICABILITY_PROMPT_VERSION = 'gap1-applicability-v1';

/** Per-array bound for matches/differences/constraints/conflicts/reusable lists. */
export const APPLICABILITY_LIST_MAX_ITEMS = 12;
/** Per-candidate analysis-content bound (the analysis needs the gist, not the full statement). */
export const APPLICABILITY_CONTENT_MAX_CHARS = 2_000;
/** Prose bound for whyRelevant. */
export const APPLICABILITY_WHY_MAX_CHARS = 600;

export class ApplicabilityService {
  constructor(private readonly evaluator: ApplicabilityPort) {}

  /**
   * Evaluates ONE batch of approved Memory candidates against the current
   * requirement. Reads nothing from storage itself — callers supply the
   * already-retrieved aggregates. Performs zero writes by construction.
   */
  async evaluate(requirement: string, memories: Memory[]): Promise<ApplicabilityOutcome> {
    const startedAt = Date.now();
    const trimmedRequirement = requirement.trim();

    if (trimmedRequirement.length === 0) {
      throw new ValidationError('Applicability requirement must be a non-empty string');
    }
    if (memories.length === 0) {
      return {
        evaluations: [],
        rejected: [],
        meta: this.meta(startedAt),
      };
    }

    const candidates: ApplicabilityCandidate[] = memories.map((memory) => ({
      memoryId: memory.id,
      type: memory.type,
      scope: memory.scope,
      title: memory.title,
      summary: memory.summary,
      content: truncate(collapse(memory.content), APPLICABILITY_CONTENT_MAX_CHARS),
      tags: [...memory.tags],
    }));

    const outcome = await this.evaluator.evaluateApplicability(trimmedRequirement, candidates, {
      promptVersion: APPLICABILITY_PROMPT_VERSION,
    });

    const candidateIds = new Set(candidates.map((candidate) => candidate.memoryId));
    const evaluations: ApplicabilityEvaluation[] = [];
    const rejected: ApplicabilityRejection[] = [];
    for (const proposal of outcome.evaluations) {
      const built = this.buildEvaluation(proposal, candidateIds);
      if (built.ok) evaluations.push(built.evaluation);
      else rejected.push(built.rejection);
    }

    return {
      evaluations,
      rejected,
      meta: { ...this.meta(startedAt), provider: outcome.meta.provider },
    };
  }

  private buildEvaluation(
    proposal: ApplicabilityProposal,
    candidateIds: Set<string>,
  ): { ok: true; evaluation: ApplicabilityEvaluation } | { ok: false; rejection: ApplicabilityRejection } {
    // --- R1: identity --------------------------------------------------------
    const memoryId = typeof proposal.memoryId === 'string' ? proposal.memoryId : undefined;
    if (!memoryId || !candidateIds.has(memoryId)) {
      return {
        ok: false,
        rejection: {
          stage: 'schema',
          rule: 'unknown-candidate',
          detail: 'memoryId must be one of the submitted candidates',
          ...(memoryId !== undefined ? { memoryId } : {}),
        },
      };
    }

    // --- R2: status from the controlled set ----------------------------------
    const status = typeof proposal.status === 'string'
      ? (APPLICABILITY_STATUSES.find((entry) => entry === (proposal.status as ApplicabilityStatus)) ?? undefined)
      : undefined;
    if (!status) {
      return {
        ok: false,
        rejection: {
          stage: 'schema',
          rule: 'status-controlled',
          detail: `Unknown applicability status "${String(proposal.status)}"`,
          memoryId,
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
        memoryId,
        status,
        whyRelevant: boundedText(proposal.whyRelevant, APPLICABILITY_WHY_MAX_CHARS),
        matches: boundedList(proposal.matches),
        differences: boundedList(proposal.differences),
        constraints: boundedList(proposal.constraints),
        conflicts: boundedList(proposal.conflicts),
        reusableKnowledge: boundedList(proposal.reusableKnowledge),
        ...(confidence !== undefined ? { confidence } : {}),
      },
    };
  }

  private meta(startedAt: number): ApplicabilityOutcome['meta'] {
    return {
      provider: this.evaluator.identity.provider,
      promptVersion: APPLICABILITY_PROMPT_VERSION,
      durationMs: Date.now() - startedAt,
    };
  }
}

// --- Shared deterministic helpers ---------------------------------------------

function collapse(value: string): string {
  return value.replace(/\s+/g, ' ').trim();
}

function truncate(text: string, limit: number): string {
  return text.length <= limit ? text : `${text.slice(0, limit)}…`;
}

/** Unknown → absent; non-string entries dropped; each entry bounded; count bounded. */
function boundedText(value: unknown, limit: number): string | undefined {
  if (typeof value !== 'string' || value.trim().length === 0) return undefined;
  return truncate(collapse(value), limit);
}

function boundedList(value: unknown): string[] {
  if (!Array.isArray(value)) return [];
  return value
    .filter((entry): entry is string => typeof entry === 'string' && entry.trim().length > 0)
    .map((entry) => truncate(collapse(entry), APPLICABILITY_WHY_MAX_CHARS))
    .slice(0, APPLICABILITY_LIST_MAX_ITEMS);
}
