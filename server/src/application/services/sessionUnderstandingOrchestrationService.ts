/**
 * Orchestrates read-only session understanding and optional analysis services.
 * Topic candidates remain transient; human review is the only path to durable Memory.
 */
import type {
  SessionUnderstandingPort, MemoryAtlasStore, MemoryQualificationOutcome, MemoryRelationshipOutcome,
  SessionSynthesisPort, SessionSynthesisResult,
} from '../ports';
import { randomUUID } from 'node:crypto';
import type { RawRecord, Session } from '../../../../src/domain';
import { LLMProviderError } from '../errors';
import { ConflictError, MalformedIdentifierError, NotFoundError, ValidationError } from '../errors';
import { TopicCandidateService } from './topicCandidateService';
import { MemoryQualificationService } from './qualificationService';
import { MemoryRelationshipService } from './relationshipService';
import { SESSION_SYNTHESIS_PROMPT_VERSION, SessionSynthesisService, coverageFor } from './sessionSynthesisService';
import type { TopicCandidate } from '../ports';

/** Session identifier gate shared with the extraction use case. */
const UUID_SESSION_PATTERN = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

export type UnderstandingOutcomeStatus = 'success' | 'empty' | 'failed';

export interface UnderstandingFailure {
  kind: 'timeout' | 'unavailable' | 'rate_limit' | 'malformed_response' | 'budget_exceeded';
  message: string;
  retryable: boolean;
}

export interface SessionUnderstandingResult {
  sessionId: string;
  status: UnderstandingOutcomeStatus;
  /** Validated transient candidates — success only. */
  topics: TopicCandidate[];
  /** Honest no-LLM outcome for sessions without semantic evidence. */
  reason?: 'no-semantic-records';
  error?: UnderstandingFailure;
  curatedRecordCount: number;
  excludedRecordCount: number;
  meta: { provider: string; model?: string; promptVersion: string; durationMs: number };
  /**
   * Optional qualification outcome for this run; failed analysis is reported without blocking review.
   * recommendations attached per candidate; 'unavailable' = the qualification
   * provider failed (honest degradation — topics are still returned and human
   * review remains fully possible; no fabricated decisions); 'skipped' = no
   * provider configured or no candidates to qualify.
   */
  qualification?: 'evaluated' | 'unavailable' | 'skipped';
  /** Optional relationship-analysis outcome; it is advisory and never a mutation trigger. */
  relationship?: 'evaluated' | 'unavailable' | 'skipped';
  /** Session-level synthesis is transient and advisory; it never mutates canonical state. */
  sessionSynthesis?: SessionSynthesisResult;
  /**
   * Present only on range runs: the task slice this result covers plus the
   * finalized session size, so reviewers see "3 of 24 records" instead of a
   * silently whole-session-shaped result. All other counts are slice-relative.
   */
  range?: { seqFirst: number; seqLastExclusive: number; sessionRecordCount: number };
}

/** A validated task slice bound for range understanding. */
export interface TaskRangeBounds {
  seqFirst: number;
  seqLastExclusive: number;
  sessionRecordCount: number;
}

const RETRYABLE: Record<UnderstandingFailure['kind'], boolean> = {
  timeout: true,
  unavailable: true,
  rate_limit: true,
  malformed_response: false,
  budget_exceeded: false,
};

function failureFrom(error: unknown): UnderstandingFailure {
  if (error instanceof LLMProviderError) {
    const kind = (
      ['timeout', 'rate_limit', 'malformed_response'].includes(error.kind)
        ? error.kind
        : 'unavailable'
    ) as UnderstandingFailure['kind'];
    const message = {
      unavailable: 'Understanding provider is unavailable',
      timeout: 'Understanding provider timed out',
      rate_limit: 'Understanding provider rate limit reached',
      malformed_response: 'Understanding provider returned an invalid response',
      budget_exceeded: 'Understanding request exceeded its budget',
    }[kind];
    return { kind, message, retryable: RETRYABLE[kind] };
  }
  if (error instanceof ValidationError) {
    return { kind: 'budget_exceeded', message: error.message, retryable: false };
  }
  return {
    kind: 'unavailable',
    message: 'Understanding failed',
    retryable: true,
  };
}

export class SessionUnderstandingOrchestrationService {
  private readonly candidates: TopicCandidateService;
  private readonly synthesis?: SessionSynthesisService;
  private readonly inFlight = new Set<string>();

  constructor(
    private readonly store: MemoryAtlasStore,
    understanding: SessionUnderstandingPort,
    generateId: () => string,
    /**
     * Optional qualification analysis runs after candidate validation. Its
     * recommendations are advisory and failures never block candidates.
     */
    private readonly qualification?: MemoryQualificationService,
    /**
     * Optional relationship analysis runs after qualification. Results are
     * advisory, read-only, and never a mutation or approval authority.
     */
    private readonly relationships?: MemoryRelationshipService,
    /** Optional session-level synthesis over validated Phase 11 artifacts. */
    sessionSynthesis?: SessionSynthesisPort,
  ) {
    this.candidates = new TopicCandidateService(understanding, generateId);
    this.synthesis = sessionSynthesis === undefined ? undefined : new SessionSynthesisService(sessionSynthesis);
  }

  /**
   * Understands ONE archived session. Repeated invocations are naturally
   * idempotent-safe: output is transient, storage is only ever read.
   */
  async understand(sessionId: string): Promise<SessionUnderstandingResult> {
    if (!UUID_SESSION_PATTERN.test(sessionId)) {
      // Invalid identifiers are rejected before downstream work.
      throw new MalformedIdentifierError(`Malformed session id: ${sessionId}`);
    }
    const session = await this.store.sessions.getById(sessionId);
    if (!session) throw new NotFoundError('Session', sessionId);
    await this.assertProjectExists(session.projectId);
    const records = await this.store.rawRecords.listBySession(sessionId);
    if (this.inFlight.has(sessionId)) {
      throw new ConflictError('Understanding is already running for this session');
    }
    this.inFlight.add(sessionId);
    try {
      return await this.execute(session, records);
    } finally {
      this.inFlight.delete(sessionId);
    }
  }

  /**
   * Analyze a bounded conversation slice supplied by an agent without saving
   * a Session or RawRecords. Server-generated IDs exist only for this call so
   * existing evidence validation and analysis providers can be reused safely.
   */
  async understandTransient(input: {
    session: Pick<Session, 'projectId' | 'title' | 'kind' | 'startedAt' | 'originTool'>;
    records: Array<Pick<RawRecord, 'sequence' | 'kind' | 'author' | 'content' | 'occurredAt'>>;
  }): Promise<SessionUnderstandingResult> {
    if (input.records.length === 0 || input.records.length > 200) {
      throw new ValidationError('transient understanding requires between 1 and 200 records');
    }
    const sessionId = randomUUID();
    const session: Session = {
      id: sessionId,
      projectId: input.session.projectId,
      title: input.session.title,
      kind: input.session.kind,
      startedAt: input.session.startedAt,
      understandingStatus: 'pending',
      ...(input.session.originTool === undefined ? {} : { originTool: input.session.originTool }),
    };
    const records: RawRecord[] = input.records.map((record) => ({
      ...record,
      id: randomUUID(),
      sessionId,
    }));
    await this.assertProjectExists(session.projectId);
    // execute() is read-only: it calls analysis providers and reads existing
    // canonical memories, but does not write sessions, records, or memories.
    return this.execute(session, records);
  }

  /**
   * Understands ONE finalized task slice [seqFirst, seqLastExclusive) of an
   * archived session. Same transient pipeline as understand(), but curation,
   * candidates, counts, and synthesis cover only the slice; out-of-range
   * records are never sent to any provider. Unresolvable ranges fail
   * explicitly — never silently widened to the whole session.
   */
  async understandRange(
    sessionId: string,
    seqFirst: number,
    seqLastExclusive: number,
  ): Promise<SessionUnderstandingResult> {
    if (!UUID_SESSION_PATTERN.test(sessionId)) {
      throw new MalformedIdentifierError(`Malformed session id: ${sessionId}`);
    }
    if (!Number.isInteger(seqFirst) || !Number.isInteger(seqLastExclusive) ||
        seqFirst < 0 || seqFirst >= seqLastExclusive) {
      throw new ValidationError('range must satisfy 0 <= seqFirst < seqLastExclusive with integers');
    }
    const session = await this.store.sessions.getById(sessionId);
    if (!session) throw new NotFoundError('Session', sessionId);
    await this.assertProjectExists(session.projectId);
    const records = await this.store.rawRecords.listBySession(sessionId);
    if (seqLastExclusive > records.length) {
      throw new ValidationError(
        `range [${seqFirst}, ${seqLastExclusive}) exceeds finalized ${records.length} records`,
      );
    }
    const slice = records.filter((record) =>
      record.sequence >= seqFirst && record.sequence < seqLastExclusive);
    if (slice.some((record) => record.sessionId !== sessionId)) {
      throw new ValidationError('range slice contains records from another session');
    }
    if (this.inFlight.has(sessionId)) {
      throw new ConflictError('Understanding is already running for this session');
    }
    this.inFlight.add(sessionId);
    try {
      return await this.execute(session, slice, {
        seqFirst,
        seqLastExclusive,
        sessionRecordCount: records.length,
      });
    } finally {
      this.inFlight.delete(sessionId);
    }
  }

  /** Server-derived project identity is revalidated before any provider call. */
  private async assertProjectExists(projectId: string | null): Promise<void> {
    if (projectId === null) return;
    const project = await this.store.projects.getById(projectId);
    if (!project) throw new NotFoundError('Project', projectId);
  }

  /**
   * Shared transient pipeline: propose topics over the given records (whole
   * session or task slice), then synthesis, qualification, and relationship
   * analysis. Reads only; failures degrade to honest failed/unavailable
   * states; understanding status rows are never touched here.
   */
  private async execute(
    session: Session,
    records: RawRecord[],
    range?: TaskRangeBounds,
  ): Promise<SessionUnderstandingResult> {
    const sessionId = session.id;
    try {
      const outcome = await this.candidates.proposeTopics(session, records);
      const result: SessionUnderstandingResult = {
        sessionId,
        status: outcome.emptyReason === 'no-semantic-records' ? 'empty' : 'success',
        topics: outcome.candidates,
        ...(outcome.emptyReason === 'no-semantic-records' ? { reason: outcome.emptyReason } : {}),
        curatedRecordCount: outcome.curatedRecordCount,
        excludedRecordCount: outcome.excludedRecordCount,
        meta: outcome.meta,
        qualification: 'skipped',
        ...(range !== undefined ? { range } : {}),
      };

      if (outcome.emptyReason === 'no-semantic-records' || !this.synthesis) {
        result.sessionSynthesis = {
          status: 'skipped',
          reason: outcome.emptyReason === 'no-semantic-records' ? 'no-topic-artifacts' : 'not-configured',
          coverage: coverageFor(result.topics),
          meta: {
            provider: this.synthesis?.identity.provider ?? 'not-configured',
            promptVersion: SESSION_SYNTHESIS_PROMPT_VERSION,
            durationMs: 0,
          },
        };
      } else {
        try {
          result.sessionSynthesis = await this.synthesis.synthesize(session, result.topics);
        } catch (error) {
          result.sessionSynthesis = {
            status: 'failed',
            coverage: coverageFor(result.topics),
            error: failureFrom(error),
            meta: {
              provider: this.synthesis.identity.provider,
              promptVersion: SESSION_SYNTHESIS_PROMPT_VERSION,
              durationMs: 0,
            },
          };
        }
      }

      // Qualification is an advisory, zero-write analysis layer. It evaluates
      // the rich document when available and never blocks human review.
      if (result.topics.length > 0 && this.qualification) {
        try {
          const analysis: MemoryQualificationOutcome = await this.qualification.qualify(
            this.store,
            result.topics.map((topic) => ({
              id: topic.id,
              title: topic.title,
              summary: topic.summary,
              content: candidateAnalysisContent(topic),
              tags: [],
              projectId: session.projectId,
              sourceRecordIds: topic.supportingRecordIds,
            })),
          );
          const byId = new Map(analysis.evaluations.map((evaluation) => [evaluation.candidateId, evaluation]));
          result.topics = result.topics.map((topic) => {
            const evaluation = byId.get(topic.id);
            return evaluation !== undefined ? { ...topic, qualification: evaluation } : topic;
          });
          result.qualification = 'evaluated';
        } catch {
          result.qualification = 'unavailable';
        }
      }

      // Relationship analysis is advisory, ephemeral, and zero-write. It never
      // mutates candidates or blocks the approval path.
      if (result.topics.length > 0 && this.relationships) {
        try {
          const analysis: MemoryRelationshipOutcome = await this.relationships.analyze(
            this.store,
            result.topics.map((topic) => ({
              id: topic.id,
              title: topic.title,
              summary: topic.summary,
              content: candidateAnalysisContent(topic),
              tags: [],
              projectId: session.projectId,
              sourceRecordIds: topic.supportingRecordIds,
            })),
          );
          const byId = new Map(analysis.evaluations.map((evaluation) => [evaluation.candidateId, evaluation]));
          result.topics = result.topics.map((topic) => {
            const evaluation = byId.get(topic.id);
            return evaluation !== undefined ? { ...topic, relationship: evaluation } : topic;
          });
          result.relationship = 'evaluated';
        } catch {
          result.relationship = 'unavailable';
        }
      }
      return result;
    } catch (error) {
      return {
        sessionId,
        status: 'failed',
        topics: [],
        error: failureFrom(error),
        curatedRecordCount: 0,
        excludedRecordCount: 0,
        meta: { provider: 'unknown', promptVersion: 'unknown', durationMs: 0 },
        ...(range !== undefined ? { range } : {}),
      };
    }
  }
}

/**
 * The rich knowledge document is the analysis input when available; otherwise
 * the composed summary fields provide the fallback.
 */
function candidateAnalysisContent(topic: TopicCandidate): string {
  if (topic.document !== undefined && topic.document.trim().length > 0) {
    return topic.document;
  }
  return [topic.summary, topic.whyNeeded, topic.whyImportant]
    .filter((value): value is string => typeof value === 'string' && value.trim().length > 0)
    .join(' ');
}
