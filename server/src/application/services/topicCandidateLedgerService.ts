/**
 * Durable topic-candidate ledger. Candidates are analytical interpretations
 * over session evidence; they are bookkeeping, never approval. Registering,
 * reviewing, or task-linking a candidate never creates, approves, or mutates
 * a Memory, proposal, embedding, or decision.
 *
 * Identity is deterministic: the candidate fingerprint binds the source
 * session, the exact supporting record set, and the candidate content, so
 * repeated processing, restarts, retries, and concurrent registration all
 * converge on one row. Semantic similarity is never consulted.
 */
import { createHash } from 'node:crypto';
import type {
  MemoryAtlasStore,
  TaskRepository,
  TopicCandidateListFilter,
  TopicCandidateRecord,
  TopicCandidateRepository,
  TopicCandidateReviewEvent,
  TopicCandidateStatus,
} from '../ports';
import {
  TOPIC_CANDIDATE_TERMINAL_STATUSES,
  TOPIC_CANDIDATE_UNDECIDED_STATUSES,
} from '../ports';
import { ConflictError, NotFoundError, ValidationError } from '../errors';
import { generateUuid7 } from '../../infrastructure/uuid7';
import {
  TOPIC_SUMMARY_MAX_CHARS,
  TOPIC_TITLE_MAX_CHARS,
  TOPIC_WHY_MAX_CHARS,
} from './topicKnowledgeArtifact';

export const TOPIC_CANDIDATE_FINGERPRINT_VERSION = 'topic-candidate-v1';

const HEX_64 = /^[a-fA-F0-9]{64}$/;
const MAX_ACTOR_LENGTH = 200;
const MAX_NOTE_LENGTH = 2000;
const MAX_SOURCE_RECORDS = 500;
const MAX_ID_LENGTH = 200;

const ALLOWED_TRANSITIONS: Record<TopicCandidateStatus, TopicCandidateStatus[]> = {
  discovered: ['awaiting_review', 'in_review', 'accepted', 'rejected', 'deferred'],
  awaiting_review: ['in_review', 'accepted', 'rejected', 'deferred'],
  in_review: ['accepted', 'rejected', 'deferred'],
  accepted: [],
  rejected: [],
  deferred: [],
};

export interface RegisterTopicCandidateInput {
  sessionId: unknown;
  sourceRecordIds: unknown;
  title: unknown;
  summary: unknown;
  whyDiscussed?: unknown;
  whyNeeded?: unknown;
  whyImportant?: unknown;
  confidence?: unknown;
  knowledgeHash?: unknown;
  documentHash?: unknown;
  coverage?: unknown;
  taskId?: unknown;
}

export interface ReviewTopicCandidateInput {
  toStatus: unknown;
  actor?: unknown;
  note?: unknown;
}

export interface AssociateCandidateTaskInput {
  taskId: unknown;
}

export interface RegisterTopicCandidateResult {
  candidate: TopicCandidateRecord;
  created: boolean;
}

function normalizeText(value: string): string {
  return value.trim().replace(/\s+/g, ' ');
}

/**
 * Stable candidate identity. Binds the source session, the exact supporting
 * record set (sorted), and the candidate content (normalized title/summary
 * plus knowledge hash). Same evidence + same content always yields the same
 * fingerprint; different record sets or different content always differ.
 * Titles alone never identify a candidate: the session and record set are
 * mandatory fingerprint inputs.
 */
export function computeCandidateFingerprint(input: {
  sessionId: string;
  sourceRecordIds: string[];
  title: string;
  summary: string;
  knowledgeHash?: string;
}): string {
  const sorted = [...input.sourceRecordIds].sort();
  return createHash('sha256')
    .update(
      [TOPIC_CANDIDATE_FINGERPRINT_VERSION, input.sessionId, sorted.join('\n'),
        normalizeText(input.title), normalizeText(input.summary),
        input.knowledgeHash ?? ''].join('\n'),
      'utf8',
    )
    .digest('hex');
}

function requiredBoundedText(value: unknown, name: string, maxChars: number): string {
  if (typeof value !== 'string' || value.trim().length === 0 || value.length > maxChars) {
    throw new ValidationError(
      `${name} must be a non-empty string of at most ${maxChars} characters`,
    );
  }
  return value.trim();
}

function optionalBoundedText(value: unknown, name: string, maxChars: number): string | undefined {
  if (value === undefined) return undefined;
  if (typeof value !== 'string' || value.trim().length === 0 || value.length > maxChars) {
    throw new ValidationError(
      `${name} must be a non-empty string of at most ${maxChars} characters when provided`,
    );
  }
  return value.trim();
}

function hex64(value: unknown, name: string): string | undefined {
  if (value === undefined) return undefined;
  if (typeof value !== 'string' || !HEX_64.test(value)) {
    throw new ValidationError(`${name} must be a 64-character hex digest when provided`);
  }
  return value.toLowerCase();
}

export class TopicCandidateLedgerService {
  constructor(
    private readonly store: MemoryAtlasStore,
    private readonly candidates: TopicCandidateRepository,
    private readonly tasks: TaskRepository,
  ) {}

  async registerCandidate(input: RegisterTopicCandidateInput): Promise<RegisterTopicCandidateResult> {
    if (typeof input.sessionId !== 'string' || input.sessionId.trim().length === 0) {
      throw new ValidationError('sessionId must be a non-empty string');
    }
    const sessionId = input.sessionId.trim();
    const session = await this.store.sessions.getById(sessionId);
    if (!session) throw new NotFoundError('Session', sessionId);

    if (!Array.isArray(input.sourceRecordIds) || input.sourceRecordIds.length === 0) {
      throw new ValidationError('sourceRecordIds must be a non-empty array of record ids');
    }
    if (input.sourceRecordIds.length > MAX_SOURCE_RECORDS) {
      throw new ValidationError(`sourceRecordIds must contain at most ${MAX_SOURCE_RECORDS} ids`);
    }
    const seen = new Set<string>();
    const sourceRecordIds: string[] = [];
    for (const entry of input.sourceRecordIds) {
      if (typeof entry !== 'string' || entry.trim().length === 0 || entry.length > MAX_ID_LENGTH) {
        throw new ValidationError('sourceRecordIds must contain non-empty id strings');
      }
      if (!seen.has(entry)) {
        seen.add(entry);
        sourceRecordIds.push(entry);
      }
    }
    // Provenance check: every cited record must exist inside the source
    // session. Fabricated, cross-session, or excluded ids are rejected, never stored.
    const stored = await this.store.rawRecords.listBySession(sessionId);
    const evidenceById = new Map(stored.map((record) => [record.id, record]));
    for (const recordId of sourceRecordIds) {
      if (!evidenceById.has(recordId)) {
        throw new ValidationError(
          `sourceRecordIds entry "${recordId}" is not part of session ${sessionId}'s stored evidence`,
        );
      }
    }
    const sequences = sourceRecordIds
      .map((id) => evidenceById.get(id)?.sequence)
      .filter((sequence): sequence is number => typeof sequence === 'number');

    const title = requiredBoundedText(input.title, 'title', TOPIC_TITLE_MAX_CHARS);
    const summary = requiredBoundedText(input.summary, 'summary', TOPIC_SUMMARY_MAX_CHARS);
    const whyDiscussed = optionalBoundedText(input.whyDiscussed, 'whyDiscussed', TOPIC_WHY_MAX_CHARS);
    const whyNeeded = optionalBoundedText(input.whyNeeded, 'whyNeeded', TOPIC_WHY_MAX_CHARS);
    const whyImportant = optionalBoundedText(input.whyImportant, 'whyImportant', TOPIC_WHY_MAX_CHARS);

    let confidence: number | undefined;
    if (input.confidence !== undefined) {
      const value = Number(input.confidence);
      if (!Number.isFinite(value) || value < 0 || value > 1) {
        throw new ValidationError('confidence must be a number between 0 and 1 when provided');
      }
      confidence = value;
    }
    const knowledgeHash = hex64(input.knowledgeHash, 'knowledgeHash');
    const documentHash = hex64(input.documentHash, 'documentHash');

    let coverage: Record<string, unknown> = {};
    if (input.coverage !== undefined) {
      if (typeof input.coverage !== 'object' || input.coverage === null || Array.isArray(input.coverage)) {
        throw new ValidationError('coverage must be an object when provided');
      }
      coverage = input.coverage as Record<string, unknown>;
    }

    let taskId: string | null = null;
    if (input.taskId !== undefined && input.taskId !== null) {
      if (typeof input.taskId !== 'string' || input.taskId.trim().length === 0) {
        throw new ValidationError('taskId must be a non-empty string or null when provided');
      }
      const task = await this.tasks.getById(input.taskId.trim());
      if (!task) throw new NotFoundError('Task', String(input.taskId));
      if (task.projectId !== session.projectId) {
        throw new ValidationError('task project must match the candidate session project');
      }
      taskId = task.id;
    }

    const fingerprint = computeCandidateFingerprint({
      sessionId,
      sourceRecordIds,
      title,
      summary,
      ...(knowledgeHash === undefined ? {} : { knowledgeHash }),
    });

    // Idempotent replay: identical evidence + content resolves to the
    // existing candidate. Different content under one fingerprint is a
    // caller error, never a merge.
    const existing = await this.candidates.findByFingerprint(fingerprint);
    if (existing) return { candidate: existing, created: false };

    const now = new Date().toISOString();
    const record: TopicCandidateRecord = {
      id: generateUuid7(),
      projectId: session.projectId,
      sessionId,
      taskId,
      candidateFingerprint: fingerprint,
      title,
      summary,
      ...(whyDiscussed === undefined ? {} : { whyDiscussed }),
      ...(whyNeeded === undefined ? {} : { whyNeeded }),
      ...(whyImportant === undefined ? {} : { whyImportant }),
      ...(confidence === undefined ? {} : { confidence }),
      ...(knowledgeHash === undefined ? {} : { knowledgeHash }),
      ...(documentHash === undefined ? {} : { documentHash }),
      sourceRecordIds,
      sourceSequenceRange: {
        first: sequences.length > 0 ? Math.min(...sequences) : -1,
        last: sequences.length > 0 ? Math.max(...sequences) : -1,
      },
      coverage,
      status: 'discovered',
      createdAt: now,
      updatedAt: now,
    };
    try {
      await this.candidates.insert(record);
    } catch (error) {
      // Concurrent duplicate registration converges on the existing row.
      const raced = await this.candidates.findByFingerprint(fingerprint);
      if (raced) return { candidate: raced, created: false };
      throw error;
    }
    await this.candidates.appendReview({
      id: generateUuid7(),
      candidateId: record.id,
      fromStatus: 'discovered',
      toStatus: 'discovered',
      note: 'candidate registered',
      createdAt: now,
    });
    return { candidate: { ...record }, created: true };
  }

  async getCandidate(candidateId: unknown): Promise<TopicCandidateRecord> {
    if (typeof candidateId !== 'string' || candidateId.trim().length === 0) {
      throw new ValidationError('candidateId must be a non-empty string');
    }
    const candidate = await this.candidates.getById(candidateId.trim());
    if (!candidate) throw new NotFoundError('TopicCandidate', String(candidateId));
    return candidate;
  }

  async listCandidates(filter: TopicCandidateListFilter): Promise<TopicCandidateRecord[]> {
    return this.candidates.list(filter);
  }

  async listUndecided(scope?: {
    projectId?: string | null;
    sessionId?: string;
    taskId?: string | null;
    limit?: number;
  }): Promise<TopicCandidateRecord[]> {
    return this.candidates.list({ ...scope, status: 'undecided' });
  }

  async getReviewHistory(candidateId: unknown): Promise<TopicCandidateReviewEvent[]> {
    const candidate = await this.getCandidate(candidateId);
    return this.candidates.listReviews(candidate.id);
  }

  async reviewCandidate(
    candidateId: unknown,
    input: ReviewTopicCandidateInput,
  ): Promise<{ candidate: TopicCandidateRecord; created: boolean }> {
    const candidate = await this.getCandidate(candidateId);
    if (typeof input.toStatus !== 'string' ||
        !(TOPIC_CANDIDATE_UNDECIDED_STATUSES as readonly string[]).includes(input.toStatus) &&
        !(TOPIC_CANDIDATE_TERMINAL_STATUSES as readonly string[]).includes(input.toStatus)) {
      throw new ValidationError(
        'toStatus must be discovered, awaiting_review, in_review, accepted, rejected, or deferred',
      );
    }
    const toStatus = input.toStatus as TopicCandidateStatus;
    if ((TOPIC_CANDIDATE_TERMINAL_STATUSES as readonly string[]).includes(candidate.status)) {
      throw new ConflictError(
        `candidate is already ${candidate.status}; terminal review outcomes preserve history`,
      );
    }
    if (toStatus === candidate.status) {
      // Duplicate review submission: idempotent no-op, no history appended.
      return { candidate, created: false };
    }
    const allowed = ALLOWED_TRANSITIONS[candidate.status];
    if (!allowed.includes(toStatus)) {
      throw new ValidationError(
        `review transition from ${candidate.status} to ${toStatus} is not permitted`,
      );
    }
    let actor: string | undefined;
    if (input.actor !== undefined) {
      if (typeof input.actor !== 'string' || input.actor.trim().length === 0 ||
          input.actor.length > MAX_ACTOR_LENGTH) {
        throw new ValidationError(
          `actor must be a non-empty string of at most ${MAX_ACTOR_LENGTH} characters when provided`,
        );
      }
      actor = input.actor.trim();
    }
    let note: string | undefined;
    if (input.note !== undefined) {
      if (typeof input.note !== 'string' || input.note.length > MAX_NOTE_LENGTH) {
        throw new ValidationError(
          `note must be a string of at most ${MAX_NOTE_LENGTH} characters when provided`,
        );
      }
      note = input.note;
    }
    // Conditional transition: concurrent reviews converge; the loser
    // observes no row and receives a conflict, never a contradictory outcome.
    const updated = await this.candidates.transitionReview(
      candidate.id, [candidate.status], toStatus, new Date().toISOString(),
    );
    if (!updated) {
      throw new ConflictError(
        'candidate review state changed concurrently; history preserved',
      );
    }
    await this.candidates.appendReview({
      id: generateUuid7(),
      candidateId: candidate.id,
      fromStatus: candidate.status,
      toStatus,
      ...(actor === undefined ? {} : { actor }),
      ...(note === undefined ? {} : { note }),
      createdAt: updated.updatedAt,
    });
    return { candidate: updated, created: true };
  }

  async associateTask(
    candidateId: unknown,
    input: AssociateCandidateTaskInput,
  ): Promise<TopicCandidateRecord> {
    const candidate = await this.getCandidate(candidateId);
    if ((TOPIC_CANDIDATE_TERMINAL_STATUSES as readonly string[]).includes(candidate.status)) {
      throw new ConflictError(
        `candidate is already ${candidate.status}; terminal candidates keep their task association`,
      );
    }
    let taskId: string | null = null;
    if (input.taskId !== undefined && input.taskId !== null) {
      if (typeof input.taskId !== 'string' || input.taskId.trim().length === 0) {
        throw new ValidationError('taskId must be a non-empty string or null');
      }
      const task = await this.tasks.getById(input.taskId.trim());
      if (!task) throw new NotFoundError('Task', String(input.taskId));
      if (task.projectId !== candidate.projectId) {
        throw new ValidationError('task project must match the candidate project');
      }
      taskId = task.id;
    }
    if (taskId === candidate.taskId) return candidate;
    const updated = await this.candidates.associateTask(
      candidate.id, taskId, new Date().toISOString(),
    );
    if (!updated) {
      throw new ConflictError(
        'candidate review state changed concurrently; history preserved',
      );
    }
    await this.candidates.appendReview({
      id: generateUuid7(),
      candidateId: candidate.id,
      fromStatus: updated.status,
      toStatus: updated.status,
      note: taskId === null ? 'task association cleared' : `task associated: ${taskId}`,
      createdAt: updated.updatedAt,
    });
    return updated;
  }
}
