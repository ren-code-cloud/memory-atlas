/**
 * PHASE 14 — adapters bridging existing Phase 13 evolution and Phase 8
 * relationships into the context-enrichment seams.
 *
 * Both adapters are READ ONLY. They add no write path, so agent context
 * generation is structurally incapable of mutating canonical knowledge.
 */
import type { Memory, MemoryRelationship } from '../../../../src/domain';
import { RELATIONSHIP_TYPES } from '../../../../src/domain';
import type {
  ContextEvolutionSource,
  ContextEvolutionSummary,
  ContextRelationshipSource,
  ContextRelationshipSummary,
} from '../ports';
import { KnowledgeEvolutionService } from './knowledgeEvolutionService';
import { summarizeEvolutionSignals } from './contextEnrichmentService';

/**
 * Bounded evolution summary backed by the real Phase 13 service.
 * One analysis per Memory, capped, and never allowed to throw into the
 * compile path.
 */
export class KnowledgeEvolutionContextSource implements ContextEvolutionSource {
  constructor(private readonly service: KnowledgeEvolutionService) {}

  async summarize(memoryId: string, options: { limit: number }): Promise<ContextEvolutionSummary> {
    const result = await this.service.analyze(memoryId, {
      corpus: 'canonical',
      laterSessionLimit: Math.min(options.limit, 25),
      // Deterministic-only: the agent context must not depend on an LLM.
      providerEnabled: false,
    });

    const bounded = result.events.slice(0, options.limit);
    const conflicts = bounded
      .filter((event) => event.status === 'conflict')
      .map((event) => `${event.eventType} in session ${event.targetSessionId || 'unknown'}: ${event.explanation.slice(0, 160)}`);

    // Disagreement evidence that exists but could not be ordered chronologically
    // is surfaced as explicit uncertainty — never silently dropped, never
    // promoted to a conflict event (no chronology is fabricated).
    const unresolvedConflicts = result.rejected.filter(
      (rejection) => rejection.rule === 'conflict-evidence-unknown-chronology',
    ).length;

    const introduced = result.events.find((event) => event.eventType === 'introduced');
    const dated = bounded
      .map((event) => event.observedAt)
      .filter((value): value is string => typeof value === 'string')
      .sort();

    return {
      signals: summarizeEvolutionSignals(
        bounded.map((event) => ({ eventType: event.eventType, signal: event.signal })),
        options.limit,
      ),
      ...(introduced !== undefined && introduced.observedAt !== null
        ? { introducedAt: introduced.observedAt }
        : {}),
      ...(result.origin.sessionId !== null ? { originSessionId: result.origin.sessionId } : {}),
      ...(dated.length > 0 ? { lastEventAt: dated[dated.length - 1] } : {}),
      conflicts,
      ...(unresolvedConflicts > 0 ? { unresolvedConflicts } : {}),
      eventCount: result.events.length,
    };
  }
}

/** Bounded Phase 8 relationship summary. Never temporal evolution. */
export class MemoryRelationshipContextSource implements ContextRelationshipSource {
  constructor(
    private readonly listForMemory: (memoryId: string) => Promise<{ outgoing: MemoryRelationship[]; incoming: MemoryRelationship[] }>,
  ) {}

  async summarize(memoryId: string, options: { limit: number }): Promise<ContextRelationshipSummary[]> {
    const { outgoing, incoming } = await this.listForMemory(memoryId);
    const all: Array<{ relationship: MemoryRelationship; other: string }> = [
      ...outgoing.map((relationship) => ({ relationship, other: relationship.targetMemoryId })),
      ...incoming.map((relationship) => ({ relationship, other: relationship.sourceMemoryId })),
    ];
    return all
      .filter((entry) => RELATIONSHIP_TYPES.includes(entry.relationship.type))
      .slice(0, options.limit)
      .map(({ relationship, other }) => ({
        relatedMemoryId: other,
        type: relationship.type,
        // Phase 8 relations are same-time similarity, NOT cross-session history.
        kind: 'phase8_similarity' as const,
        detail: `phase8 relationship ${relationship.type} (origin=${relationship.origin}, confidence=${relationship.confidence})`,
      }));
  }
}

export type { Memory };
