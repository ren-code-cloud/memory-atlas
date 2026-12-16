/**
 * Durable task continuity bookkeeping. Tasks are evidence-bound ranges of
 * development work that can span sessions; they authorize nothing.
 * Creating, linking, completing, or abandoning a task never creates,
 * approves, or mutates a Memory, proposal, or decision.
 */
import type {
  MemoryAtlasStore,
  TaskRecord,
  TaskRepository,
  TaskSessionLink,
} from '../ports';
import { ConflictError, NotFoundError, ValidationError } from '../errors';
import { generateUuid7 } from '../../infrastructure/uuid7';

const FINGERPRINT_PATTERN = /^[a-f0-9]{64}$/i;
const MAX_SIGNALS = 20;
const MAX_OBJECTIVE_LENGTH = 2000;
const MAX_EVIDENCE_IDS = 500;
const MAX_ID_LENGTH = 200;
const KNOWN_SIGNALS = [
  'explicit-marker',
  'completion-cue',
  'unresolved-cue',
  'explicit-memory-request',
] as const;
const REPORTED_OUTCOMES = ['completed-like', 'unresolved-like', 'unknown'] as const;

export interface RegisterTaskInput {
  projectId?: unknown;
  originSessionId: unknown;
  seqFirst: unknown;
  seqLastExclusive: unknown;
  fingerprint: unknown;
  fingerprintVersion: unknown;
  assessmentFingerprint?: unknown;
  assessmentVersion?: unknown;
  signals?: unknown;
  reportedOutcome: unknown;
  objective?: unknown;
  evidence?: unknown;
  parentTaskId?: unknown;
}

export interface RegisterTaskResult {
  task: TaskRecord;
  created: boolean;
}

function asRecord(value: unknown, name: string): Record<string, unknown> {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) {
    throw new ValidationError(`${name} must be an object`);
  }
  return value as Record<string, unknown>;
}

function idList(value: unknown, name: string): string[] {
  if (value === undefined) return [];
  if (!Array.isArray(value)) throw new ValidationError(`${name} must be an array of ids`);
  if (value.length > MAX_EVIDENCE_IDS) {
    throw new ValidationError(`${name} must contain at most ${MAX_EVIDENCE_IDS} ids`);
  }
  return value.map((entry) => {
    if (typeof entry !== 'string' || entry.trim().length === 0 || entry.length > MAX_ID_LENGTH) {
      throw new ValidationError(`${name} must contain non-empty id strings`);
    }
    return entry;
  });
}

export class TaskService {
  constructor(
    private readonly store: MemoryAtlasStore,
    private readonly tasks: TaskRepository,
  ) {}
  async registerTask(input: RegisterTaskInput): Promise<RegisterTaskResult> {
    const originSessionId = typeof input.originSessionId === 'string' && input.originSessionId.trim().length > 0
      ? input.originSessionId.trim()
      : undefined;
    if (!originSessionId) throw new ValidationError('originSessionId must be a non-empty string');
    const session = await this.store.sessions.getById(originSessionId);
    if (!session) throw new NotFoundError('Session', originSessionId);

    const seqFirst = input.seqFirst;
    const seqLastExclusive = input.seqLastExclusive;
    if (typeof seqFirst !== 'number' || !Number.isInteger(seqFirst) || seqFirst < 0 ||
        typeof seqLastExclusive !== 'number' || !Number.isInteger(seqLastExclusive) ||
        seqLastExclusive <= seqFirst) {
      throw new ValidationError('task range must satisfy 0 <= seqFirst < seqLastExclusive (integers)');
    }
    const fingerprint = typeof input.fingerprint === 'string' ? input.fingerprint.trim() : '';
    if (!FINGERPRINT_PATTERN.test(fingerprint)) {
      throw new ValidationError('fingerprint must be a 64-character hex digest');
    }
    const fingerprintVersion = typeof input.fingerprintVersion === 'string'
      ? input.fingerprintVersion.trim() : '';
    if (fingerprintVersion.length === 0 || fingerprintVersion.length > 50) {
      throw new ValidationError('fingerprintVersion must be a non-empty string of at most 50 characters');
    }
    let assessmentFingerprint: string | undefined;
    if (input.assessmentFingerprint !== undefined) {
      const value = typeof input.assessmentFingerprint === 'string' ? input.assessmentFingerprint.trim() : '';
      if (!FINGERPRINT_PATTERN.test(value)) {
        throw new ValidationError('assessmentFingerprint must be a 64-character hex digest');
      }
      assessmentFingerprint = value;
    }
    let assessmentVersion: number | undefined;
    if (input.assessmentVersion !== undefined) {
      if (typeof input.assessmentVersion !== 'number' || !Number.isInteger(input.assessmentVersion) ||
          input.assessmentVersion < 1) {
        throw new ValidationError('assessmentVersion must be a positive integer');
      }
      assessmentVersion = input.assessmentVersion;
    }
    let signals: string[] = [];
    if (input.signals !== undefined) {
      if (!Array.isArray(input.signals) || input.signals.length > MAX_SIGNALS) {
        throw new ValidationError(`signals must be an array of at most ${MAX_SIGNALS} strings`);
      }
      signals = input.signals.map((entry) => {
        if (typeof entry !== 'string' || !(KNOWN_SIGNALS as readonly string[]).includes(entry)) {
          throw new ValidationError(`unknown task signal "${String(entry)}"`);
        }
        return entry;
      });
    }
    if (typeof input.reportedOutcome !== 'string' ||
        !(REPORTED_OUTCOMES as readonly string[]).includes(input.reportedOutcome)) {
      throw new ValidationError('reportedOutcome must be completed-like, unresolved-like, or unknown');
    }
    let objective: string | undefined;
    if (input.objective !== undefined) {
      if (typeof input.objective !== 'string' || input.objective.trim().length === 0) {
        throw new ValidationError('objective must be a non-empty string when provided');
      }
      if (input.objective.length > MAX_OBJECTIVE_LENGTH) {
        throw new ValidationError(`objective must be at most ${MAX_OBJECTIVE_LENGTH} characters`);
      }
      objective = input.objective;
    }
    const evidenceRaw = input.evidence === undefined ? {} : asRecord(input.evidence, 'evidence');
    const evidence = {
      recordIds: idList(evidenceRaw.recordIds, 'evidence.recordIds'),
      memoryIds: idList(evidenceRaw.memoryIds, 'evidence.memoryIds'),
      decisionCandidateIds: idList(evidenceRaw.decisionCandidateIds, 'evidence.decisionCandidateIds'),
    };

    let projectId: string | null = session.projectId;
    if (input.projectId !== undefined && input.projectId !== null) {
      if (typeof input.projectId !== 'string' || input.projectId.trim().length === 0) {
        throw new ValidationError('projectId must be a non-empty string or null');
      }
      const project = await this.store.projects.getById(input.projectId.trim());
      if (!project) throw new NotFoundError('Project', String(input.projectId));
      projectId = project.id;
    }
    if (projectId !== session.projectId) {
      throw new ValidationError('task project must match the origin session project');
    }

    let parentTaskId: string | undefined;
    if (input.parentTaskId !== undefined && input.parentTaskId !== null) {
      if (typeof input.parentTaskId !== 'string' || input.parentTaskId.trim().length === 0) {
        throw new ValidationError('parentTaskId must be a non-empty string when provided');
      }
      const parent = await this.tasks.getById(input.parentTaskId.trim());
      if (!parent) throw new NotFoundError('Task', String(input.parentTaskId));
      if (parent.projectId !== projectId) {
        throw new ValidationError('parent task project must match the task project');
      }
      if (parent.id === fingerprint) {
        throw new ValidationError('a task cannot be its own parent');
      }
      parentTaskId = parent.id;
    }

    // Idempotent replay: identical fingerprint resolves to the existing task.
    // Different content under one fingerprint is a caller error, never a merge.
    const existing = await this.tasks.findByFingerprint(fingerprint);
    if (existing) {
      // Crash-recovery: a prior attempt may have inserted the row without its
      // origin link; the link insert is idempotent, so ensure it here.
      await this.tasks.insertLink({ taskId: existing.id, sessionId: originSessionId, role: 'origin' });
      return { task: existing, created: false };
    }

    const now = new Date().toISOString();
    const record: TaskRecord = {
      id: generateUuid7(),
      projectId,
      originSessionId,
      seqFirst,
      seqLastExclusive,
      fingerprint,
      fingerprintVersion,
      ...(assessmentFingerprint === undefined ? {} : { assessmentFingerprint }),
      ...(assessmentVersion === undefined ? {} : { assessmentVersion }),
      signals,
      reportedOutcome: input.reportedOutcome as TaskRecord['reportedOutcome'],
      ...(objective === undefined ? {} : { objective }),
      status: 'active',
      evidence,
      ...(parentTaskId === undefined ? {} : { parentTaskId }),
      createdAt: now,
      updatedAt: now,
    };
    try {
      await this.tasks.insert(record);
    } catch (error) {
      // Concurrent duplicate registration converges on the existing row.
      const raced = await this.tasks.findByFingerprint(fingerprint);
      if (raced) return { task: raced, created: false };
      throw error;
    }
    await this.tasks.insertLink({ taskId: record.id, sessionId: originSessionId, role: 'origin' });
    return { task: { ...record }, created: true };
  }

  async linkSession(taskId: unknown, sessionId: unknown, role: unknown): Promise<{ link: TaskSessionLink; created: boolean }> {
    if (typeof taskId !== 'string' || taskId.trim().length === 0) {
      throw new ValidationError('taskId must be a non-empty string');
    }
    if (typeof sessionId !== 'string' || sessionId.trim().length === 0) {
      throw new ValidationError('sessionId must be a non-empty string');
    }
    if (role !== 'origin' && role !== 'continued' && role !== 'referenced') {
      throw new ValidationError('role must be origin, continued, or referenced');
    }
    const task = await this.tasks.getById(taskId.trim());
    if (!task) throw new NotFoundError('Task', String(taskId));
    const session = await this.store.sessions.getById((sessionId as string).trim());
    if (!session) throw new NotFoundError('Session', String(sessionId));
    if (session.projectId !== task.projectId) {
      throw new ValidationError('linked session project must match the task project');
    }
    const existing = (await this.tasks.listLinks(task.id)).find((link) => link.sessionId === session.id);
    if (existing) return { link: existing, created: false };
    const link = await this.tasks.insertLink({ taskId: task.id, sessionId: session.id, role });
    return { link, created: true };
  }

  async transitionStatus(
    taskId: unknown,
    toStatus: unknown,
    evidence?: unknown,
  ): Promise<TaskRecord> {
    if (typeof taskId !== 'string' || taskId.trim().length === 0) {
      throw new ValidationError('taskId must be a non-empty string');
    }
    if (toStatus !== 'completed' && toStatus !== 'abandoned') {
      throw new ValidationError('toStatus must be completed or abandoned');
    }
    const task = await this.tasks.getById(taskId.trim());
    if (!task) throw new NotFoundError('Task', String(taskId));
    if (task.status !== 'active') {
      throw new ConflictError(`task is already ${task.status}; terminal states preserve history`);
    }
    let mergedEvidence = task.evidence;
    if (evidence !== undefined) {
      const extra = asRecord(evidence, 'evidence');
      const merge = (base: string[] | undefined, addition: string[]): string[] =>
        [...new Set([...(base ?? []), ...addition])];
      mergedEvidence = {
        recordIds: merge(task.evidence.recordIds, idList(extra.recordIds, 'evidence.recordIds')),
        memoryIds: merge(task.evidence.memoryIds, idList(extra.memoryIds, 'evidence.memoryIds')),
        decisionCandidateIds: merge(
          task.evidence.decisionCandidateIds, idList(extra.decisionCandidateIds, 'evidence.decisionCandidateIds')),
      };
      // Additive merge only, persisted before the transition is evaluated.
      const merged = await this.tasks.mergeEvidence(task.id, {
        recordIds: mergedEvidence.recordIds ?? [],
        memoryIds: mergedEvidence.memoryIds ?? [],
        decisionCandidateIds: mergedEvidence.decisionCandidateIds ?? [],
      });
      if (!merged) throw new NotFoundError('Task', task.id);
      mergedEvidence = merged.evidence;
    }
    if (toStatus === 'completed') {
      const current = await this.tasks.getById(task.id);
      const proof = current?.evidence;
      if (!proof || ((proof.recordIds ?? []).length === 0 && (proof.memoryIds ?? []).length === 0)) {
        throw new ValidationError('completing a task requires evidence (recordIds or memoryIds)');
      }
    }
    const updated = await this.tasks.transitionFromActive(task.id, toStatus as 'completed' | 'abandoned', new Date().toISOString());
    if (!updated) throw new ConflictError(`task is already terminal; history preserved`);
    return updated;
  }

  async getTask(taskId: unknown): Promise<TaskRecord> {
    if (typeof taskId !== 'string' || taskId.trim().length === 0) {
      throw new ValidationError('taskId must be a non-empty string');
    }
    const task = await this.tasks.getById(taskId.trim());
    if (!task) throw new NotFoundError('Task', String(taskId));
    return task;
  }

  async listTaskSessions(taskId: unknown): Promise<TaskSessionLink[]> {
    await this.getTask(taskId);
    return this.tasks.listLinks((taskId as string).trim());
  }
}
