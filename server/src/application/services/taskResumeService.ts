/**
 * Read-only task resume bundle. Composes durable task identity with existing
 * evidence — origin/continued sessions, reconstruction slices, linked
 * memories, relationships, and the decision ledger.
 *
 * READ-ONLY BY CONSTRUCTION: holds no write ports. Only getById/list
 * reads; never insert/update/transition, never providers, never embeddings.
 * Derived labels (continuity, next actions) are computed from stored facts
 * and marked as derived; unknowns are explicit, never guessed.
 */
import type {
  MemoryAtlasStore,
  MemoryDecisionRepository,
  TaskRepository,
} from '../ports';
import type { Memory } from '../../../../src/domain';
import { NotFoundError } from '../errors';
import { reconstructSession, type ReconstructedConversation } from './sessionReconstructionService';

export interface TaskResumeMemoryView {
  memoryId: string;
  title: string;
  summary: string;
  type: Memory['type'];
  status: Memory['status'];
  evidenceRecordIds: string[];
  relationships: Array<{
    otherMemoryId: string;
    type: string;
    origin: string;
    direction: 'outgoing' | 'incoming';
  }>;
}

export interface TaskResumeDecisionView {
  sessionId: string;
  candidateId: string;
  decision: string;
  actor: string;
  memoryId?: string;
  createdAt: string;
  decidedAt?: string;
}

export interface TaskResumeBundle {
  readOnly: true;
  generatedAt: string;
  task: {
    id: string;
    projectId: string | null;
    fingerprint: string;
    fingerprintVersion: string;
    seqFirst: number;
    seqLastExclusive: number;
    reportedOutcome: string;
    signals: string[];
    objective?: string;
    status: string;
    parentTaskId?: string;
    createdAt: string;
    updatedAt: string;
  };
  originSession: {
    id: string;
    title: string;
    kind: string;
    startedAt: string;
    ended: boolean;
    understandingStatus: string;
    recordCount: number;
  } | null;
  linkedSessions: Array<{
    sessionId: string;
    role: string;
    title?: string;
    startedAt?: string;
    ended: boolean;
    recordCount?: number;
    missing?: boolean;
  }>;
  /** Origin session reconstruction sliced to the task range. */
  reconstruction: ReconstructedConversation | null;
  completedWork: TaskResumeMemoryView[];
  outstandingWork: TaskResumeMemoryView[];
  decisions: TaskResumeDecisionView[];
  openThreads: Array<{ memoryId: string; title: string; summary: string }>;
  /** Derived from open items only; never invented steps. */
  nextActions: string[];
  unknowns: string[];
}

export class TaskResumeService {
  constructor(
    private readonly store: MemoryAtlasStore,
    private readonly tasks: Pick<TaskRepository, 'getById' | 'listLinks'>,
    private readonly decisions: Pick<MemoryDecisionRepository, 'listForSession'>,
  ) {}

  async resumeTask(taskId: string): Promise<TaskResumeBundle> {
    const task = await this.tasks.getById(taskId);
    if (!task) throw new NotFoundError('Task', taskId);
    const links = await this.tasks.listLinks(task.id);

    const originSession = await this.store.sessions.getById(task.originSessionId);
    const linkedSessions: TaskResumeBundle['linkedSessions'] = [];
    const sessionDecisions: TaskResumeBundle['decisions'] = [];
    const sessionIds = new Set<string>();
    for (const link of links) {
      if (sessionIds.has(link.sessionId)) continue;
      sessionIds.add(link.sessionId);
      const session = await this.store.sessions.getById(link.sessionId);
      if (!session) {
        linkedSessions.push({ sessionId: link.sessionId, role: link.role, ended: false, missing: true });
        continue;
      }
      const records = await this.store.rawRecords.listBySession(session.id);
      linkedSessions.push({
        sessionId: session.id,
        role: link.role,
        title: session.title,
        startedAt: session.startedAt,
        ended: session.endedAt !== undefined,
        recordCount: records.length,
      });
      for (const entry of await this.decisions.listForSession(session.id)) {
        sessionDecisions.push({
          sessionId: session.id,
          candidateId: entry.candidateId,
          decision: entry.decision,
          actor: entry.actor,
          ...(entry.memoryId === undefined ? {} : { memoryId: entry.memoryId }),
          createdAt: entry.createdAt,
          ...(entry.decidedAt === undefined ? {} : { decidedAt: entry.decidedAt }),
        });
      }
    }

    let reconstruction: ReconstructedConversation | null = null;
    if (originSession) {
      const records = await this.store.rawRecords.listBySession(originSession.id);
      const sliced = records.filter((record) =>
        record.sequence >= task.seqFirst && record.sequence < task.seqLastExclusive);
      reconstruction = reconstructSession(originSession, sliced);
    }

    // Completed = active approved knowledge among evidence-listed memories
    // and origin-session-linked memories, deduplicated by id.
    const seen = new Map<string, Memory>();
    for (const memoryId of task.evidence.memoryIds ?? []) {
      const memory = await this.store.memories.getById(memoryId);
      if (memory) seen.set(memory.id, memory);
    }
    if (originSession) {
      for (const memory of await this.store.memories.listBySession(originSession.id)) {
        if (!seen.has(memory.id)) seen.set(memory.id, memory);
      }
    }
    const viewOf = async (memory: Memory): Promise<TaskResumeMemoryView> => {
      const relations = await this.store.relationships.listForMemory(memory.id);
      return {
        memoryId: memory.id,
        title: memory.title,
        summary: memory.summary,
        type: memory.type,
        status: memory.status,
        evidenceRecordIds: memory.sources
          .filter((source) => source.sessionId === task.originSessionId && source.recordId !== undefined)
          .map((source) => source.recordId as string),
        relationships: [
          ...relations.outgoing.map((edge) => ({
            otherMemoryId: edge.targetMemoryId,
            type: edge.type,
            origin: edge.origin,
            direction: 'outgoing' as const,
          })),
          ...relations.incoming.map((edge) => ({
            otherMemoryId: edge.sourceMemoryId,
            type: edge.type,
            origin: edge.origin,
            direction: 'incoming' as const,
          })),
        ],
      };
    };
    const completedWork: TaskResumeMemoryView[] = [];
    for (const memory of [...seen.values()].filter((entry) => entry.status === 'active')) {
      completedWork.push(await viewOf(memory));
    }
    const outstandingWork: TaskResumeMemoryView[] = [];
    for (const memory of [...seen.values()].filter((entry) => entry.type === 'unresolved_work')) {
      outstandingWork.push(await viewOf(memory));
    }
    const openThreads = outstandingWork.map((memory) => ({
      memoryId: memory.memoryId,
      title: memory.title,
      summary: memory.summary,
    }));

    const unknowns: string[] = [];
    if (!task.objective) {
      unknowns.push('No task objective recorded; objective is unknown, not inferred.');
    }
    if (completedWork.length === 0 && outstandingWork.length === 0) {
      unknowns.push('No memories linked to this task; completed and outstanding work are unknown.');
    }
    if (sessionDecisions.length === 0) {
      unknowns.push('No human decisions recorded for the linked sessions.');
    }
    const outcomes = new Set(sessionDecisions.map((entry) => entry.decision));
    if (outcomes.size > 1) {
      unknowns.push('Linked sessions have mixed decision outcomes; see decisions — no automatic reconciliation applied.');
    }
    if (!originSession) {
      unknowns.push('Origin session record is missing; reconstruction unavailable.');
    }
    const superseded = [...seen.values()].filter((memory) => memory.status === 'superseded');
    if (superseded.length > 0) {
      unknowns.push(
        `${superseded.length} linked memor${superseded.length === 1 ? 'y is' : 'ies are'} superseded; ` +
        'resolve current versions via supersedes relationships, not assumed.',
      );
    }

    const nextActions: string[] = openThreads.map(
      (thread) => `Review open thread: ${thread.title}`,
    );
    if (openThreads.length === 0) {
      nextActions.push('No open threads recorded; confirm completion explicitly — nothing auto-completes.');
    }

    return {
      readOnly: true,
      generatedAt: new Date().toISOString(),
      task: {
        id: task.id,
        projectId: task.projectId,
        fingerprint: task.fingerprint,
        fingerprintVersion: task.fingerprintVersion,
        seqFirst: task.seqFirst,
        seqLastExclusive: task.seqLastExclusive,
        reportedOutcome: task.reportedOutcome,
        signals: task.signals,
        ...(task.objective === undefined ? {} : { objective: task.objective }),
        status: task.status,
        ...(task.parentTaskId === undefined ? {} : { parentTaskId: task.parentTaskId }),
        createdAt: task.createdAt,
        updatedAt: task.updatedAt,
      },
      originSession: originSession ? {
        id: originSession.id,
        title: originSession.title,
        kind: originSession.kind,
        startedAt: originSession.startedAt,
        ended: originSession.endedAt !== undefined,
        understandingStatus: originSession.understandingStatus,
        recordCount: (await this.store.rawRecords.listBySession(originSession.id)).length,
      } : null,
      linkedSessions,
      reconstruction,
      completedWork,
      outstandingWork,
      decisions: sessionDecisions,
      openThreads,
      nextActions,
      unknowns,
    };
  }
}
