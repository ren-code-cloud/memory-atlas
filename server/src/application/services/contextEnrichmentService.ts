/**
 * PHASE 14 — currentness classification and bounded enrichment.
 *
 * Decides HOW a retrieved Memory is presented to an agent (current /
 * historical / superseded / deprecated / conflicted / uncertain) and attaches a
 * BOUNDED summary of Phase 13 evolution plus Phase 8 relationships.
 *
 * Hard rules:
 *  - This is a DELIVERY classification. It never mutates Memory lifecycle.
 *  - Historical knowledge is still delivered; it is simply never presented as
 *    current guidance. Removing it would lose useful context.
 *  - Every summary field comes from a real pipeline signal. Nothing is inferred
 *    to make the package look richer than the evidence supports.
 */
import type { Memory } from '../../../../src/domain';
import type {
  ContextCurrencyState,
  ContextEvolutionSource,
  ContextEvolutionSummary,
  ContextRelationshipSource,
  ContextRelationshipSummary,
  ContextSelectionSignal,
} from '../ports';

/**
 * Bounded enrichment. Evolution analysis is evidence-gathering, so it is
 * applied only to the highest-ranked candidates, never the whole corpus.
 */
export const CONTEXT_ENRICHMENT_CANDIDATE_LIMIT = 5;
export const CONTEXT_EVOLUTION_EVENT_LIMIT = 8;
export const CONTEXT_RELATIONSHIP_LIMIT = 6;

/** Strongest historical signal first — reuse/validation outrank exposure. */
const SIGNAL_PRIORITY = ['contradicted', 'superseded', 'deprecated', 'validated', 'reused', 'adapted', 'delivered'] as const;

/**
 * Currentness is derived from the Memory lifecycle AND real evolution evidence.
 * Supersession/deprecation are never inferred from age or similarity.
 */
export function classifyCurrentness(
  memory: Pick<Memory, 'status'>,
  evolution?: ContextEvolutionSummary,
): ContextCurrencyState {
  const signals = new Set(evolution?.signals ?? []);

  // Lifecycle governance performed by a human is authoritative for presentation.
  if (memory.status === 'superseded' || signals.has('superseded')) return 'superseded';
  if (memory.status === 'archived' || signals.has('deprecated')) return 'deprecated';
  if (memory.status === 'invalidated') return 'uncertain';

  // Conflict outranks a clean "current" label: contested knowledge must be
  // presented as contested even though the Memory is still active.
  if (signals.has('contradicted')) return 'conflicted';
  if (memory.status !== 'active') return 'uncertain';
  // PHASE 14 REMEDIATION — conflict-evidence visibility: known reports of
  // disagreement whose chronology could NOT be established are not silently
  // dropped. The knowledge may still be current, but the system cannot claim
  // that, so it degrades to `uncertain` (the established semantic for
  // unresolved currentness) and the evolution lines state the limitation
  // explicitly. No chronology is fabricated; no conflict event is invented.
  if ((evolution?.unresolvedConflicts ?? 0) > 0) return 'uncertain';

  // Active and unchallenged, but with real history: present as current and let
  // the evolution summary carry the nuance.
  if (evolution?.eventCount !== undefined && evolution.eventCount > 1) return 'current';
  if (evolution !== undefined && evolution.eventCount > 0) return 'current';
  return 'current';
}

export interface ContextEnrichment {
  currentness: ContextCurrencyState;
  evolution?: ContextEvolutionSummary;
  relationships?: ContextRelationshipSummary[];
  signals: ContextSelectionSignal[];
}

export interface EnrichmentInput {
  memory: Memory;
  similarity: number;
  /**
   * OPTIONAL final hybrid score / match type from a richer retrieval leg;
   * present only when the configured source supplies them. Descriptive only.
   */
  score?: number;
  matchType?: 'exact' | 'lexical' | 'semantic' | 'hybrid';
  requestedProjectId?: string | null;
  requestedType?: Memory['type'];
  requestedTag?: string;
  matchedTags?: string[];
}

/**
 * Honest retrieval-viability signal for one candidate. When a richer retrieval
 * leg supplies a final score (e.g. the Phase 12 hybrid ranker), the signal
 * reports THAT score with its match type instead of a misleading zero
 * similarity for lexical-only hits. Descriptive, never confidence.
 */
export function retrievalEvidenceSignal(input: {
  similarity: number;
  score?: number;
  matchType?: 'exact' | 'lexical' | 'semantic' | 'hybrid';
}): ContextSelectionSignal {
  if (input.score !== undefined) {
    const lexicalLeg = input.matchType === 'exact' || input.matchType === 'lexical';
    return {
      reason: lexicalLeg ? 'lexical_match' : 'semantic_match',
      detail: `hybrid retrieval ${input.matchType ?? 'semantic'} score ${input.score.toFixed(4)} (descriptive, not confidence)`,
    };
  }
  return {
    reason: 'semantic_match',
    detail: `hybrid retrieval similarity ${input.similarity.toFixed(4)} (descriptive, not confidence)`,
  };
}

/**
 * Deterministic selection signals. Only signals the pipeline actually observed
 * are emitted — an item is never justified by an invented reason.
 */
export function selectionSignals(
  input: EnrichmentInput,
  currentness: ContextCurrencyState,
): ContextSelectionSignal[] {
  const signals: ContextSelectionSignal[] = [];
  signals.push(retrievalEvidenceSignal(input));
  if (input.requestedProjectId !== undefined && input.memory.projectId === input.requestedProjectId) {
    signals.push({ reason: 'project_match', detail: `matched the requested project ${input.requestedProjectId}` });
  }
  if (input.requestedType !== undefined && input.memory.type === input.requestedType) {
    signals.push({ reason: 'explicit_filter', detail: `matched the requested memory type ${input.requestedType}` });
  }
  if (input.requestedTag !== undefined && input.memory.tags.includes(input.requestedTag)) {
    signals.push({ reason: 'tag_match', detail: `carries the requested tag ${input.requestedTag}` });
  }
  if (input.memory.status !== 'active') {
    signals.push({
      reason: 'historical_only',
      detail: `lifecycle status is ${input.memory.status}; delivered as historical context, not current guidance`,
    });
  }
  if (currentness === 'conflicted') {
    signals.push({ reason: 'evolution_relevance', detail: 'later evidence conflicts with this knowledge' });
  }
  return signals;
}

export class ContextEnrichmentService {
  constructor(
    private readonly evolution?: ContextEvolutionSource,
    private readonly relationships?: ContextRelationshipSource,
  ) {}

  /** True when this service can add anything beyond lifecycle status. */
  get hasSources(): boolean {
    return this.evolution !== undefined || this.relationships !== undefined;
  }

  /**
   * Enriches ONE candidate. Failures degrade honestly: the caller still
   * delivers the underlying knowledge, with `unavailable` recorded.
   */
  async enrich(
    input: EnrichmentInput,
    options: { includeEvolution: boolean; includeRelationships: boolean },
  ): Promise<ContextEnrichment> {
    let evolution: ContextEvolutionSummary | undefined;
    let relationships: ContextRelationshipSummary[] | undefined;

    if (options.includeEvolution && this.evolution !== undefined) {
      try {
        evolution = await this.evolution.summarize(input.memory.id, { limit: CONTEXT_EVOLUTION_EVENT_LIMIT });
      } catch {
        // Honest gap: the agent is told evolution is unavailable rather than
        // being shown an item that looks un-evolved.
        evolution = { signals: [], conflicts: [], eventCount: 0, unavailable: true };
      }
    }
    if (options.includeRelationships && this.relationships !== undefined) {
      try {
        relationships = await this.relationships.summarize(input.memory.id, { limit: CONTEXT_RELATIONSHIP_LIMIT });
      } catch {
        relationships = [];
      }
    }

    const currentness = classifyCurrentness(input.memory, evolution);
    return {
      currentness,
      ...(evolution !== undefined ? { evolution } : {}),
      ...(relationships !== undefined && relationships.length > 0 ? { relationships } : {}),
      signals: selectionSignals(input, currentness),
    };
  }
}

/**
 * Condenses Phase 13 events into the strongest distinct signals.
 *
 * A `reused` event whose evidence is DELIVERY-ONLY contributes `delivered`,
 * not `reused` — the agent must never be told knowledge was reused when the
 * only evidence is that it was handed over.
 */
export function summarizeEvolutionSignals(
  events: Array<{ eventType: string; signal: string }>,
  limit: number,
): Array<ContextEvolutionSummary['signals'][number]> {
  const present = new Set<string>();
  for (const event of events) {
    // Origin is not a strength signal.
    if (event.eventType === 'introduced') continue;
    if (event.eventType === 'reused' && event.signal === 'delivered') {
      present.add('delivered');
      continue;
    }
    if ((SIGNAL_PRIORITY as readonly string[]).includes(event.eventType)) {
      present.add(event.eventType);
    }
  }
  const ordered = SIGNAL_PRIORITY.filter((signal) => present.has(signal));
  return ordered.slice(0, limit) as Array<ContextEvolutionSummary['signals'][number]>;
}

export { SIGNAL_PRIORITY };
