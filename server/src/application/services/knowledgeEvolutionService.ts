/**
 * Phase 13 — Cross-Session Knowledge Evolution.
 *
 * Answers "what happened to this knowledge AFTER it was created?" by joining
 * canonical Memory provenance, reuse evidence, human governance, and later
 * sessions. Every event is derived, advisory, and read-only.
 *
 * DESIGN RULES ENFORCED HERE
 *  1. DETERMINISTIC FIRST. Reuse/adaptation/validation/conflict are classified
 *     from stored evidence without any LLM. A provider may only ADD `extended`
 *     interpretation, and its output is untrusted and re-validated.
 *  2. EVIDENCE HIERARCHY IS NOT COLLAPSED. retrieved < delivered < applicable
 *     < reused < validated. Delivery NEVER implies reuse; retrieval never
 *     implies anything at all.
 *  3. CHRONOLOGY IS REQUIRED. A "later" event needs targetSession >= origin.
 *     Ambiguous timestamps yield `unknown`, never an invented order.
 *  4. ZERO MUTATION. This module cannot reach a Memory write. `superseded` and
 *     `deprecated` events only OBSERVE governance a human already performed.
 *  5. NO SECOND STORE. Nothing is persisted; events regenerate deterministically
 *     from canonical data, so re-analysis can never duplicate history.
 */
import { createHash } from 'node:crypto';
import { AI_CONFIDENCE_CEILING } from '../../../../src/domain';
import type { Memory } from '../../../../src/domain';
import type {
  KnowledgeEvolutionCandidateContext,
  KnowledgeEvolutionEvent,
  KnowledgeEvolutionEvidence,
  KnowledgeEvolutionEventType,
  KnowledgeEvolutionOrigin,
  KnowledgeEvolutionPort,
  KnowledgeEvolutionProposal,
  KnowledgeEvolutionReadPort,
  KnowledgeEvolutionRejection,
  KnowledgeEvolutionResult,
  KnowledgeEvolutionSignal,
  KnowledgeEvolutionStatus,
} from '../ports';
import { KNOWLEDGE_EVOLUTION_EVENT_TYPES } from '../ports';
import { LLMProviderError } from '../errors';
import { validateEvolutionProposals } from './knowledgeEvolutionValidation';

export const KNOWLEDGE_EVOLUTION_PROMPT_VERSION = 'phase13-knowledge-evolution-v1';

/** Bounded analysis: how many later sessions may be examined per Memory. */
export const KNOWLEDGE_EVOLUTION_LATER_SESSION_LIMIT = 25;
/** Bounded analysis: how many provider candidates may be classified per run. */
export const KNOWLEDGE_EVOLUTION_MAX_PROVIDER_CANDIDATES = 12;

export interface KnowledgeEvolutionOptions {
  /** Production default is 'canonical'; fixture knowledge is opt-in only. */
  corpus?: 'canonical' | 'fixture' | 'all';
  laterSessionLimit?: number;
  maxProviderCandidates?: number;
  /** Disables the optional provider entirely (deterministic-only mode). */
  providerEnabled?: boolean;
}

export class KnowledgeEvolutionService {
  constructor(
    private readonly store: { memories: { getById(id: string): Promise<Memory | null> } },
    private readonly reader: KnowledgeEvolutionReadPort,
    private readonly provider?: KnowledgeEvolutionPort,
  ) {}

  get identity(): { provider: string } {
    return { provider: this.provider?.identity.provider ?? 'deterministic-only' };
  }

  async analyze(
    memoryId: string,
    options: KnowledgeEvolutionOptions = {},
  ): Promise<KnowledgeEvolutionResult> {
    const startedAt = Date.now();
    const corpus = options.corpus ?? 'canonical';
    const laterLimit = Math.min(
      options.laterSessionLimit ?? KNOWLEDGE_EVOLUTION_LATER_SESSION_LIMIT,
      KNOWLEDGE_EVOLUTION_LATER_SESSION_LIMIT,
    );

    const memory = await this.store.memories.getById(memoryId);
    if (memory === null) throw new LLMProviderError('unavailable', `Memory ${memoryId} was not found`);

    // --- Corpus boundary ---------------------------------------------------
    // Fixture knowledge must never surface as production evolution.
    if (corpus !== 'all' && (memory.corpus ?? 'canonical') !== corpus) {
      return this.refuse(memoryId, originUnknown(memoryId), [
        {
          stage: 'boundary',
          rule: 'corpus-not-eligible',
          detail: `Memory is ${memory.corpus ?? 'canonical'} and the analysis is scoped to ${corpus}`,
        },
      ], 'no-evidence', startedAt);
    }

    const origin = await this.resolveOrigin(memory);
    const events: KnowledgeEvolutionEvent[] = [];
    const rejected: KnowledgeEvolutionRejection[] = [];
    const candidatesOverflow: string[] = [];

    // --- Origin event: introduced -------------------------------------------
    // A candidate is NOT knowledge. Only a canonical Memory with provenance
    // and a human approval decision counts as introduced.
    events.push(...this.introducedEvents(memory, origin));

    // --- Governance-observed events (no provider) --------------------------
    events.push(...this.governanceEvents(memory, origin));

    // --- Later-session evidence --------------------------------------------
    const [feedback, delivery, rawLaterSessions, decisions, relationships] = await Promise.all([
      this.reader.feedbackFor(memory.id),
      this.reader.deliverySessions(memory.id, laterLimit),
      this.reader.laterSessions({
        afterIso: origin.occurredAt,
        projectId: memory.projectId,
        limit: laterLimit,
        corpus,
      }),
      this.reader.decisionsFor(memory.id),
      this.reader.relationshipsFor(memory.id),
    ]);
    // Defence in depth: the read port is bounded, but the bound is enforced
    // HERE too, so a misbehaving adapter cannot widen the analysis window.
    const laterSessions = rawLaterSessions.slice(0, laterLimit);

    // Sessions that reported reuse/delivery of THIS Memory must be candidates
    // even when they produced no Memory of their own — otherwise genuine
    // cross-session reuse is invisible precisely because nothing was extracted.
    const evidenceSessionIds = [
      ...new Set([...feedback.map((row) => row.sessionId), ...delivery.map((row) => row.sessionId)]),
    ].filter((sessionId) => !laterSessions.some((session) => session.id === sessionId));
    if (evidenceSessionIds.length > 0) {
      const resolved = await this.reader.sessionsByIds(evidenceSessionIds, laterLimit);
      for (const session of resolved) {
        if (laterSessions.length < laterLimit) laterSessions.push(session);
        else candidatesOverflow.push(session.id);
      }
      for (const missing of evidenceSessionIds.filter((id) => !resolved.some((session) => session.id === id))) {
        rejected.push({
          stage: 'evidence',
          rule: 'evidence-session-unresolvable',
          detail: `reuse evidence references session ${missing}, which could not be resolved`,
          source: missing,
        });
      }
    }

    let candidatesAnalysed = 0;
    let candidatesSkipped = 0;

    // Bounded candidate context: only later sessions that actually appear in
    // some evidence stream are worth analysing. This is what keeps Phase 13
    // off the all-Memories x all-sessions path.
    const evidenceBySession = new Map<string, SessionEvidence>();
    for (const row of feedback) evidenceBucket(evidenceBySession, row.sessionId).feedback.push(row);
    for (const row of delivery) evidenceBucket(evidenceBySession, row.sessionId).delivered.push(row);

    const candidateContexts: KnowledgeEvolutionCandidateContext[] = [];
    for (const session of laterSessions) {
      // The ORIGIN session is not a later session. Reuse feedback recorded in
      // the same session that produced the Memory describes that session, not
      // cross-session evolution, so it is excluded here rather than being
      // silently relabelled as a later event.
      if (origin.sessionId !== null && session.id === origin.sessionId) {
        rejected.push({
          stage: 'chronology',
          rule: 'same-session-not-later',
          detail: `session ${session.id} is the origin session; same-session feedback is not cross-session evolution`,
          source: session.id,
        });
        candidatesSkipped += 1;
        continue;
      }
      const hit = evidenceBySession.get(session.id);
      // Cross-project boundary is checked BEFORE the evidence short-circuit:
      // a later session in another project is only analysable when an actor
      // actually reported reuse across that boundary.
      const crossProject = session.projectId !== memory.projectId;
      if (crossProject && (hit === undefined || hit.feedback.length === 0)) {
        rejected.push({
          stage: 'boundary',
          rule: 'cross-project-without-evidence',
          detail: `session ${session.id} belongs to another project and carries no reuse evidence`,
          source: session.id,
        });
        candidatesSkipped += 1;
        continue;
      }
      if (hit === undefined) {
        candidatesSkipped += 1;
        continue;
      }
      // Chronology gate: a "later" event requires target >= origin.
      if (!isAtOrAfter(session.startedAt, origin.occurredAt)) {
        rejected.push({
          stage: 'chronology',
          rule: 'target-not-after-origin',
          detail: origin.occurredAt === null
            ? `chronology could not be established for session ${session.id} (origin timestamp unavailable)`
            : `session ${session.id} starts before the origin session`,
          source: session.id,
        });
        // CONFLICT-EVIDENCE VISIBILITY (Phase 14 remediation): a known report of
        // disagreement (incorrect/outdated feedback) whose chronology cannot be
        // established is NOT silently dropped — it is recorded as an explicit
        // rejection so delivery can degrade to "uncertain" instead of presenting
        // the Memory as plainly current. No event is fabricated; no ordering is
        // invented; the disagreement itself (the feedback row) remains a fact.
        const conflictRows = hit.feedback.filter(
          (row) => row.outcome === 'incorrect' || row.outcome === 'outdated',
        );
        if (conflictRows.length > 0) {
          const actors = [...new Set(conflictRows.map((row) => `${row.outcome} by ${row.actor}`))];
          rejected.push({
            stage: 'evidence',
            rule: 'conflict-evidence-unknown-chronology',
            detail: `${conflictRows.length} report(s) of disagreement exist for this Memory ` +
              `(${actors.join('; ')}), but chronology could not be established, ` +
              `so no conflict event is claimed`,
            source: session.id,
          });
        }
        candidatesSkipped += 1;
        continue;
      }
      candidatesAnalysed += 1;
      events.push(...this.sessionEvents(memory, origin, session, hit, crossProject));
      if (candidateContexts.length < (options.maxProviderCandidates ?? KNOWLEDGE_EVOLUTION_MAX_PROVIDER_CANDIDATES)) {
        candidateContexts.push({
          memoryId: memory.id,
          memoryTitle: memory.title,
          memorySummary: memory.summary,
          memoryStatus: memory.status,
          projectId: memory.projectId,
          originSessionId: origin.sessionId,
          originSourceRecordIds: origin.sourceRecordIds,
          laterSessionId: session.id,
          laterSessionTitle: session.title,
          laterSessionStartedAt: session.startedAt,
          laterProjectId: session.projectId,
          laterSourceRecordIds: hit.delivered.map((row) => row.recordId),
          feedback: hit.feedback,
          deliveredInLaterSession: hit.delivered.length > 0,
        });
      }
    }

    // --- Optional provider interpretation (extended only) --------------------
    if (options.providerEnabled !== false && this.provider && candidateContexts.length > 0) {
      const providerEvents = await this.providerEvents(memory, origin, candidateContexts);
      events.push(...providerEvents.events);
      rejected.push(...providerEvents.rejected);
    }

    // Human-decision provenance strengthens the `introduced` anchor.
    if (decisions.length === 0) {
      rejected.push({
        stage: 'evidence',
        rule: 'no-approval-decision',
        detail: 'no human approval decision is recorded for this Memory; origin is reported as unresolved',
        source: memory.id,
      });
    }

    // Sessions that carried real evidence but did not fit the analysis bound
    // are reported as omissions rather than silently ignored.
    for (const sessionId of candidatesOverflow) {
      rejected.push({
        stage: 'boundary',
        rule: 'analysis-bound-exceeded',
        detail: `session ${sessionId} carries evidence but was outside the analysis bound of ${laterLimit} later sessions`,
        source: sessionId,
      });
    }

    events.push(...this.relationshipEvents(memory, origin, relationships, evidenceBySession, laterSessions));

    const deduped = dedupeEvents(events);
    const status: KnowledgeEvolutionResult['status'] =
      deduped.length === 0 ? 'unavailable' : deduped.some((event) => event.status === 'conflict') ? 'partial' : 'available';

    return {
      status,
      memoryId: memory.id,
      origin,
      events: sortChronologically(deduped),
      rejected,
      analysis: {
        laterSessionsExamined: laterSessions.length,
        candidatesAnalysed,
        candidatesSkipped,
        limit: laterLimit,
      },
      meta: {
        provider: this.identity.provider,
        ...(this.provider !== undefined ? { promptVersion: KNOWLEDGE_EVOLUTION_PROMPT_VERSION } : { promptVersion: 'deterministic-only' }),
        durationMs: Date.now() - startedAt,
      },
    };
  }

  /**
   * Origin comes from Memory PROVENANCE. A Memory whose provenance cannot
   * resolve to exactly one session reports `unknown` rather than guessing from
   * createdAt.
   */
  private async resolveOrigin(memory: Memory): Promise<KnowledgeEvolutionOrigin> {
    const raw = await this.reader.originFor(memory.id);
    if (raw.sessionId === null) {
      return {
        memoryId: memory.id,
        sessionId: null,
        topicId: null,
        sourceRecordIds: raw.sourceRecordIds,
        occurredAt: null,
        resolution: raw.sourceRecordIds.length > 0 ? 'partial' : 'unknown',
        detail: raw.sourceRecordIds.length > 0
          ? 'provenance spans multiple sessions or lacks a session anchor; chronology is unknown'
          : 'no raw_record provenance could be resolved for this Memory',
      };
    }
    return {
      memoryId: memory.id,
      sessionId: raw.sessionId,
      // Topic identity is Phase 11 derived and transient; a topic id alone is
      // not evidence, so the origin topic stays unknown unless a later run
      // supplies topic reconstruction. Chronology does not depend on it.
      topicId: null,
      sourceRecordIds: raw.sourceRecordIds,
      occurredAt: raw.occurredAt,
      resolution: raw.occurredAt === null ? 'partial' : 'resolved',
      detail: raw.occurredAt === null
        ? 'origin session resolved but has no usable start time; chronology is unknown'
        : 'origin resolved from Memory provenance',
    };
  }

  /** `introduced` requires canonical status + provenance + a human decision. */
  private introducedEvents(memory: Memory, origin: KnowledgeEvolutionOrigin): KnowledgeEvolutionEvent[] {
    if (origin.sessionId === null) {
      return [{
        evolutionId: evolutionId(memory.id, 'introduced', null, null),
        eventType: 'introduced',
        status: 'unknown',
        signal: 'governance',
        sourceMemoryId: memory.id,
        originSessionId: null,
        originTopicId: null,
        targetMemoryId: null,
        targetSessionId: origin.sessionId ?? '',
        targetTopicId: null,
        observedAt: null,
        evidence: [],
        explanation:
          'The origin of this Memory could not be resolved from provenance, so its introduction cannot be dated.',
      }];
    }
    const evidence: KnowledgeEvolutionEvidence[] = origin.sourceRecordIds.map((recordId) => ({
      kind: 'source_record' as const,
      sessionId: origin.sessionId as string,
      sourceRecordIds: [recordId],
      detail: `originating source record for Memory ${memory.id}`,
    }));
    return [{
      evolutionId: evolutionId(memory.id, 'introduced', origin.sessionId, null),
      eventType: 'introduced',
      status: 'observed',
      signal: 'governance',
      sourceMemoryId: memory.id,
      originSessionId: origin.sessionId,
      originTopicId: null,
      targetMemoryId: null,
      targetSessionId: origin.sessionId,
      targetTopicId: null,
      observedAt: origin.occurredAt,
      evidence,
      explanation:
        'This Memory became canonical reusable knowledge through the human approval boundary.',
    }];
  }

  /**
   * `superseded` / `deprecated` only OBSERVE governance a human already
   * performed (Memory lifecycle or a human/system relationship). Phase 13
   * never performs them.
   */
  private governanceEvents(memory: Memory, origin: KnowledgeEvolutionOrigin): KnowledgeEvolutionEvent[] {
    const events: KnowledgeEvolutionEvent[] = [];
    const sessionId = origin.sessionId ?? '';
    if (memory.status === 'superseded') {
      events.push({
        evolutionId: evolutionId(memory.id, 'superseded', sessionId, null),
        eventType: 'superseded',
        status: 'observed',
        signal: 'governance',
        sourceMemoryId: memory.id,
        originSessionId: origin.sessionId,
        originTopicId: null,
        targetMemoryId: null,
        targetSessionId: sessionId,
        targetTopicId: null,
        observedAt: memory.updatedAt,
        evidence: [{
          kind: 'lifecycle_status',
          sessionId,
          sourceRecordIds: [],
          actor: 'system',
          occurredAt: memory.updatedAt,
          detail: `Memory lifecycle status is "superseded", set by human governance`,
        }],
        explanation:
          'Human governance marked this Memory superseded. Phase 13 observes that decision and did not make it.',
      });
    }
    if (memory.status === 'archived') {
      events.push({
        evolutionId: evolutionId(memory.id, 'deprecated', sessionId, null),
        eventType: 'deprecated',
        status: 'observed',
        signal: 'governance',
        sourceMemoryId: memory.id,
        originSessionId: origin.sessionId,
        originTopicId: null,
        targetMemoryId: null,
        targetSessionId: sessionId,
        targetTopicId: null,
        observedAt: memory.updatedAt,
        evidence: [{
          kind: 'lifecycle_status',
          sessionId,
          sourceRecordIds: [],
          actor: 'system',
          occurredAt: memory.updatedAt,
          detail: `Memory lifecycle status is "archived", set by human governance`,
        }],
        explanation:
          'Human governance archived this Memory, so it remains historically relevant but should no longer be used. Phase 13 observed the decision and did not make it.',
      });
    }
    return events;
  }

  /**
   * Per-session evidence classification. The signal hierarchy is the contract:
   * delivery alone is never upgraded to reuse.
   */
  private sessionEvents(
    memory: Memory,
    origin: KnowledgeEvolutionOrigin,
    session: { id: string; title: string; startedAt: string; projectId: string | null },
    hit: SessionEvidence,
    crossProject: boolean,
  ): KnowledgeEvolutionEvent[] {
    const events: KnowledgeEvolutionEvent[] = [];
    const crossNote = crossProject ? ' This spans project boundaries and required explicit reuse evidence.' : '';

    // --- delivered (exposure, explicitly NOT reuse) -------------------------
    if (hit.delivered.length > 0) {
      events.push({
        evolutionId: evolutionId(memory.id, 'reused', session.id, ['delivered', ...hit.delivered.map((row) => row.recordId)]),
        eventType: 'reused',
        // Delivery is exposure only. It is reported `inferred` at BEST and is
        // never presented as actual reuse without feedback.
        status: 'inferred',
        signal: 'delivered',
        sourceMemoryId: memory.id,
        originSessionId: origin.sessionId,
        originTopicId: null,
        targetMemoryId: null,
        targetSessionId: session.id,
        targetTopicId: null,
        observedAt: hit.delivered[0].occurredAt,
        evidence: hit.delivered.map((row) => ({
          kind: 'source_record' as const,
          sessionId: session.id,
          sourceRecordIds: [row.recordId],
          detail: 'the capture archive records this Memory as delivered reference context in this session',
        })),
        explanation:
          `This Memory was DELIVERED as reference context in a later session. Delivery is exposure, not proof of reuse.${crossNote}`,
      });
    }

    for (const row of hit.feedback) {
      const base = {
        sourceMemoryId: memory.id,
        originSessionId: origin.sessionId,
        originTopicId: null,
        targetMemoryId: null,
        targetSessionId: session.id,
        targetTopicId: null,
        evidence: [{
          kind: 'reuse_feedback' as const,
          sessionId: row.sessionId,
          sourceRecordIds: [],
          actor: row.actor,
          occurredAt: row.createdAt,
          detail: `reuse feedback: outcome=${row.outcome} action=${row.reuseAction}${row.note === undefined ? '' : ` note="${row.note.slice(0, 120)}"`}`,
        }],
        observedAt: row.createdAt,
      };

      // --- reused: an actor actually USED the knowledge as-is ---------------
      if (row.reuseAction === 'used_as_is') {
        events.push({
          ...base,
          evolutionId: evolutionId(memory.id, 'reused', session.id, ['used_as_is', row.id]),
          eventType: 'reused',
          status: 'observed',
          signal: 'reused',
          explanation: `A ${row.actor} actor reported using this Memory as-is in a later session.${crossNote}`,
        });
      }

      // --- adapted: reused but changed for a different context ---------------
      if (row.reuseAction === 'adapted') {
        events.push({
          ...base,
          evolutionId: evolutionId(memory.id, 'adapted', session.id, ['adapted', row.id]),
          eventType: 'adapted',
          status: 'observed',
          signal: 'reused',
          explanation:
            `A ${row.actor} actor reported adapting this Memory to a different context. ` +
            'The original applicability is preserved; Phase 13 records the change without asserting which context is correct.',
        });
      }

      // --- validated: later evidence confirms it worked ----------------------
      if (row.reuseAction !== 'not_used' && (row.outcome === 'useful' || row.outcome === 'partially_useful')) {
        events.push({
          ...base,
          evolutionId: evolutionId(memory.id, 'validated', session.id, ['validated', row.id]),
          eventType: 'validated',
          status: 'observed',
          signal: 'validated',
          explanation:
            `A ${row.actor} actor reported this Memory as ${row.outcome} after using it in a later session.`,
        });
      }

      // --- contradicted: reported as conflict, never as a verdict ------------
      if (row.outcome === 'incorrect' || row.outcome === 'outdated') {
        events.push({
          ...base,
          evolutionId: evolutionId(memory.id, 'contradicted', session.id, ['contradicted', row.id]),
          eventType: 'contradicted',
          // CONFLICT, not fact. This says "later evidence disagrees", never
          // "this Memory is wrong".
          status: 'conflict',
          signal: 'reused',
          explanation:
            `A ${row.actor} actor reported this Memory as ${row.outcome} in a later session. ` +
            'This is recorded as conflicting evidence. Phase 13 does not decide which side is correct; ' +
            'a human decision would be required to change canonical state.',
        });
      }
    }

    return events;
  }

  /** Phase 8 / domain relationships are context, never evolution by themselves. */
  private relationshipEvents(
    memory: Memory,
    origin: KnowledgeEvolutionOrigin,
    relationships: Array<{
      id: string; type: string; direction: 'outgoing' | 'incoming';
      otherMemoryId: string; origin: string; createdAt: string;
    }>,
    evidenceBySession: Map<string, SessionEvidence>,
    laterSessions: Array<{ id: string; startedAt: string }>,
  ): KnowledgeEvolutionEvent[] {
    const events: KnowledgeEvolutionEvent[] = [];
    for (const relationship of relationships) {
      if (relationship.type !== 'supersedes' || relationship.direction !== 'incoming') continue;
      if (relationship.origin !== 'human' && relationship.origin !== 'system') continue;
      events.push({
        evolutionId: evolutionId(memory.id, 'superseded', relationship.otherMemoryId, [relationship.id]),
        eventType: 'superseded',
        status: 'observed',
        signal: 'governance',
        sourceMemoryId: memory.id,
        originSessionId: origin.sessionId,
        originTopicId: null,
        targetMemoryId: relationship.otherMemoryId,
        targetSessionId: relationship.otherMemoryId,
        targetTopicId: null,
        observedAt: relationship.createdAt,
        evidence: [{
          kind: 'memory_relationship',
          sessionId: '',
          sourceRecordIds: [],
          relatedMemoryId: relationship.otherMemoryId,
          actor: relationship.origin,
          occurredAt: relationship.createdAt,
          detail: `a ${relationship.origin}-asserted "supersedes" relationship points at this Memory`,
        }],
        explanation:
          'A human- or system-asserted supersedes relationship records that newer knowledge replaced this Memory. ' +
          'Phase 13 observes that relationship; it did not create it.',
      });
    }
    // Suppress unused-parameter confusion without weakening the signature.
    void evidenceBySession;
    void laterSessions;
    return events;
  }

  /**
   * The ONLY event a provider may contribute is `extended`, and only as an
   * inference with real evidence. Everything else is deterministic.
   */
  private async providerEvents(
    memory: Memory,
    origin: KnowledgeEvolutionOrigin,
    candidates: KnowledgeEvolutionCandidateContext[],
  ): Promise<{ events: KnowledgeEvolutionEvent[]; rejected: KnowledgeEvolutionRejection[] }> {
    const provider = this.provider!;
    let outcome: Awaited<ReturnType<KnowledgeEvolutionPort['analyzeEvolution']>>;
    try {
      outcome = await provider.analyzeEvolution(candidates, { promptVersion: KNOWLEDGE_EVOLUTION_PROMPT_VERSION });
    } catch (error) {
      return {
        events: [],
        rejected: [{
          stage: 'schema',
          rule: 'provider-failed',
          detail: error instanceof Error ? error.message : 'evolution provider failed',
        }],
      };
    }
    const { events, rejected } = validateEvolutionProposals(outcome.proposals, candidates, memory.id);
    return {
      events: events.map((event) => ({
        evolutionId: evolutionId(memory.id, event.eventType, event.targetSessionId, event.evidence.flatMap((entry) => entry.sourceRecordIds)),
        eventType: event.eventType,
        // A provider can never assert `observed`; its best is `inferred`.
        status: event.status === 'observed' ? 'inferred' as const : event.status,
        signal: 'inferred' as KnowledgeEvolutionSignal,
        sourceMemoryId: memory.id,
        originSessionId: origin.sessionId,
        originTopicId: null,
        targetMemoryId: event.targetMemoryId,
        targetSessionId: event.targetSessionId,
        targetTopicId: null,
        observedAt: event.observedAt,
        evidence: event.evidence,
        explanation: event.explanation,
        ...(event.confidence !== undefined ? { confidence: event.confidence } : {}),
      })),
      rejected,
    };
  }

  private refuse(
    memoryId: string,
    origin: KnowledgeEvolutionOrigin,
    rejected: KnowledgeEvolutionRejection[],
    reason: KnowledgeEvolutionResult['reason'],
    startedAt: number,
  ): KnowledgeEvolutionResult {
    return {
      status: 'unavailable',
      memoryId,
      origin,
      events: [],
      rejected,
      analysis: { laterSessionsExamined: 0, candidatesAnalysed: 0, candidatesSkipped: 0, limit: 0 },
      reason,
      meta: {
        provider: this.identity.provider,
        promptVersion: this.provider === undefined ? 'deterministic-only' : KNOWLEDGE_EVOLUTION_PROMPT_VERSION,
        durationMs: Date.now() - startedAt,
      },
    };
  }
}

// --- Deterministic helpers ----------------------------------------------------

type FeedbackRow = KnowledgeEvolutionCandidateContext['feedback'][number];
type DeliveryRow = { sessionId: string; recordId: string; occurredAt: string };

/** Per-session evidence buckets. The two shapes stay distinct, never merged. */
interface SessionEvidence {
  feedback: FeedbackRow[];
  delivered: DeliveryRow[];
}

function evidenceBucket(
  map: Map<string, SessionEvidence>,
  sessionId: string,
): SessionEvidence {
  const existing = map.get(sessionId);
  if (existing !== undefined) return existing;
  const created: SessionEvidence = { feedback: [], delivered: [] };
  map.set(sessionId, created);
  return created;
}

/** Chronology gate. A null or unparseable boundary is never treated as "after". */
export function isAtOrAfter(candidateIso: string, originIso: string | null): boolean {
  if (originIso === null) return false;
  const candidate = Date.parse(candidateIso);
  const origin = Date.parse(originIso);
  if (Number.isNaN(candidate) || Number.isNaN(origin)) return false;
  return candidate >= origin;
}

/**
 * Content-addressed identity. Deliberately excludes array position and provider
 * output order, so re-running analysis or reordering equivalent provider
 * output yields the SAME id — duplication is structurally impossible.
 */
export function evolutionId(
  sourceMemoryId: string,
  eventType: KnowledgeEvolutionEventType | string,
  targetSessionId: string | null,
  discriminator: string[] | null,
): string {
  const parts = [sourceMemoryId, eventType, targetSessionId ?? '', ...(discriminator ?? []).map((value) => value.trim().toLowerCase())];
  return `evolution-${createHash('sha256').update(parts.join('\n'), 'utf8').digest('hex').slice(0, 24)}`;
}

/** Deduplication by identity; first occurrence wins deterministically. */
function dedupeEvents(events: KnowledgeEvolutionEvent[]): KnowledgeEvolutionEvent[] {
  const byId = new Map<string, KnowledgeEvolutionEvent>();
  for (const event of events) {
    if (!byId.has(event.evolutionId)) byId.set(event.evolutionId, event);
  }
  return [...byId.values()];
}

/**
 * Timeline ordering uses real timestamps. Events with unknown chronology sort
 * last and are never given an invented position.
 */
export function sortChronologically(events: KnowledgeEvolutionEvent[]): KnowledgeEvolutionEvent[] {
  return [...events].sort((left, right) => {
    const leftTime = left.observedAt === null ? Number.POSITIVE_INFINITY : Date.parse(left.observedAt);
    const rightTime = right.observedAt === null ? Number.POSITIVE_INFINITY : Date.parse(right.observedAt);
    if (Number.isNaN(leftTime) && Number.isNaN(rightTime)) return 0;
    if (leftTime !== rightTime) return leftTime - rightTime;
    return left.evolutionId.localeCompare(right.evolutionId);
  });
}

function originUnknown(memoryId: string): KnowledgeEvolutionOrigin {
  return {
    memoryId,
    sessionId: null,
    topicId: null,
    sourceRecordIds: [],
    occurredAt: null,
    resolution: 'unknown',
    detail: 'origin could not be resolved',
  };
}

export function clampEvolutionConfidence(value: unknown): number | undefined {
  if (typeof value !== 'number' || !Number.isFinite(value)) return undefined;
  if (value < 0 || value > 1) return undefined;
  return Math.min(value, AI_CONFIDENCE_CEILING);
}

export { KNOWLEDGE_EVOLUTION_EVENT_TYPES, KNOWLEDGE_EVOLUTION_PROMPT_VERSION as PROMPT_VERSION };
export type { KnowledgeEvolutionProposal, KnowledgeEvolutionStatus };
