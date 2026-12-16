/**
 * Records bounded reuse evidence after Memory delivery.
 * Feedback is actor-attributed data; it never mutates Memory, retrieval, or policy.
 */
import type {
  ApplicabilityStatus,
  MemoryAtlasStore,
  MemoryReuseFeedbackRecord,
  ReuseAction,
  ReuseFeedbackActor,
  ReuseOutcome,
} from '../ports';
import {
  APPLICABILITY_STATUSES,
  REUSE_ACTORS,
  REUSE_ACTIONS,
  REUSE_OUTCOMES,
} from '../ports';
import { ConflictError, NotFoundError, ValidationError } from '../errors';
import { newReuseFeedbackId } from '../../infrastructure/database/repositories/memoryReuseFeedbackRepository';

export const REUSE_FEEDBACK_NOTE_MAX_CHARS = 500;

export interface ReuseFeedbackInput {
  memoryId: unknown;
  sessionId: unknown;
  outcome: unknown;
  reuseAction: unknown;
  actor?: unknown;
  note?: unknown;
  applicabilityStatus?: unknown;
}

export class ReuseFeedbackService {
  constructor(
    private readonly store: MemoryAtlasStore,
    private readonly feedback: {
      insert(record: MemoryReuseFeedbackRecord): Promise<void>;
      listForMemory(memoryId: string): Promise<MemoryReuseFeedbackRecord[]>;
    },
  ) {}

  async submit(input: ReuseFeedbackInput): Promise<MemoryReuseFeedbackRecord> {
    const memoryId = requireId(input.memoryId, 'memoryId');
    const sessionId = requireId(input.sessionId, 'sessionId');

    // R1: the evaluated Memory must exist — ANY lifecycle state (feedback is
    // about a past delivery, not about current truth; superseded knowledge can
    // honestly be reported outdated).
    const memory = await this.store.memories.getById(memoryId);
    if (!memory) throw new NotFoundError('Memory', memoryId);

    // R2: the delivery context must be a real archived session.
    const session = await this.store.sessions.getById(sessionId);
    if (!session) throw new NotFoundError('Session', sessionId);

    const outcome = requireEnum<ReuseOutcome>(input.outcome, REUSE_OUTCOMES, 'outcome');
    const reuseAction = requireEnum<ReuseAction>(input.reuseAction, REUSE_ACTIONS, 'reuseAction');
    const actor: ReuseFeedbackActor = input.actor === undefined || input.actor === null
      ? 'human'
      : requireEnum<ReuseFeedbackActor>(input.actor, REUSE_ACTORS, 'actor');
    const applicabilityStatus = input.applicabilityStatus === undefined || input.applicabilityStatus === null
      ? undefined
      : requireEnum<ApplicabilityStatus>(input.applicabilityStatus, APPLICABILITY_STATUSES, 'applicabilityStatus');

    // R4: note is bounded and rejected (never silently truncated).
    let note: string | undefined;
    if (input.note !== undefined && input.note !== null) {
      if (typeof input.note !== 'string') {
        throw new ValidationError('note must be a string');
      }
      const trimmed = input.note.trim();
      if (trimmed.length === 0) {
        note = undefined;
      } else if (trimmed.length > REUSE_FEEDBACK_NOTE_MAX_CHARS) {
        throw new ValidationError(
          `note exceeds ${REUSE_FEEDBACK_NOTE_MAX_CHARS} characters`,
        );
      } else {
        note = trimmed;
      }
    }

    const record: MemoryReuseFeedbackRecord = {
      id: newReuseFeedbackId(),
      memoryId,
      sessionId,
      outcome,
      reuseAction,
      actor,
      ...(note !== undefined ? { note } : {}),
      ...(applicabilityStatus !== undefined ? { applicabilityStatus } : {}),
      createdAt: new Date().toISOString(),
    };

    try {
      await this.feedback.insert(record);
    } catch (error) {
      const message = (error as Error).message ?? '';
      if (/duplicate key/i.test(message)) {
        throw new ConflictError(
          `reuse feedback already recorded for memory=${memoryId} session=${sessionId} ` +
          `outcome=${outcome} reuseAction=${reuseAction} actor=${actor}`,
        );
      }
      throw error;
    }
    return record;
  }

  async listForMemory(memoryId: string): Promise<MemoryReuseFeedbackRecord[]> {
    const memory = await this.store.memories.getById(memoryId);
    if (!memory) throw new NotFoundError('Memory', memoryId);
    return this.feedback.listForMemory(memoryId);
  }
}

function requireId(value: unknown, name: string): string {
  if (typeof value !== 'string' || value.trim().length === 0) {
    throw new ValidationError(`${name} must be a non-empty string`);
  }
  return value;
}

function requireEnum<T extends string>(
  value: unknown,
  allowed: readonly T[],
  name: string,
): T {
  if (typeof value !== 'string' || !allowed.includes(value as T)) {
    throw new ValidationError(
      `Unknown ${name} "${String(value)}"; expected one of: ${allowed.join(', ')}`,
    );
  }
  return value as T;
}
