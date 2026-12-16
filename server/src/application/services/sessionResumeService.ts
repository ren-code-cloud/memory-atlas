/**
 * Read-only session/task resume bundle. Composes existing evidence —
 * session archive, reconstruction, linked memories, relationships, and the
 * decision ledger — into one structured handoff for a new session.
 *
 * READ-ONLY BY CONSTRUCTION: this service holds no write ports. It calls
 * only getById/listBySession/listForSession/listForMemory reads, never
 * save/insert/set/update, never providers, never embeddings. Every
 * unavailable category is reported explicitly in `unknowns`; nothing is
 * inferred or fabricated.
 */
import type {
  Memory,
  MemoryRelationship,
  RawRecord,
  Session,
} from '../../../../src/domain';
import type {
  MemoryAtlasStore,
  MemoryDecisionRepository,
} from '../ports';
import { NotFoundError } from '../errors';
import { reconstructSession, type ReconstructedConversation } from './sessionReconstructionService';

export interface ResumeLinkedMemory {
  id: string;
  title: string;
  summary: string;
  type: Memory['type'];
  status: Memory['status'];
  importance: Memory['importance'];
  confidence: number;
  origin: Memory['origin'];
  corpus: Memory['corpus'];
  tags: string[];
  createdAt: string;
  /** Evidence record/session ids inside the resumed session. */
  evidenceRecordIds: string[];
  relationships: Array<{
    otherMemoryId: string;
    type: MemoryRelationship['type'];
    origin: MemoryRelationship['origin'];
    direction: 'outgoing' | 'incoming';
  }>;
}

export interface ResumeDecisionView {
  candidateId: string;
  decision: string;
  actor: string;
  memoryId?: string;
  createdAt: string;
  decidedAt?: string;
}

export interface SessionResumeBundle {
  readOnly: true;
  generatedAt: string;
  session: {
    id: string;
    projectId: string | null;
    title: string;
    kind: Session['kind'];
    startedAt: string;
    endedAt?: string;
    understandingStatus: Session['understandingStatus'];
    originTool?: string;
    recordCount: number;
  };
  reconstruction: ReconstructedConversation;
  linkedMemories: ResumeLinkedMemory[];
  decisions: ResumeDecisionView[];
  openThreads: Array<{ memoryId: string; title: string; summary: string }>;
  /** Categories with no evidence, stated explicitly — never guessed. */
  unknowns: string[];
}

export class SessionResumeService {
  constructor(
    private readonly store: MemoryAtlasStore,
    private readonly decisions: Pick<MemoryDecisionRepository, 'listForSession'>,
  ) {}

  async resume(sessionId: string): Promise<SessionResumeBundle> {
    const session = await this.store.sessions.getById(sessionId);
    if (!session) throw new NotFoundError('Session', sessionId);
    const records: RawRecord[] = await this.store.rawRecords.listBySession(sessionId);
    const reconstruction = reconstructSession(session, records);
    const linked = await this.store.memories.listBySession(sessionId);
    const decisions = await this.decisions.listForSession(sessionId);

    const linkedMemories: ResumeLinkedMemory[] = [];
    for (const memory of linked) {
      const relations = await this.store.relationships.listForMemory(memory.id);
      const evidenceRecordIds = memory.sources
        .filter((source) => source.sessionId === sessionId && source.recordId !== undefined)
        .map((source) => source.recordId as string);
      linkedMemories.push({
        id: memory.id,
        title: memory.title,
        summary: memory.summary,
        type: memory.type,
        status: memory.status,
        importance: memory.importance,
        confidence: memory.confidence,
        origin: memory.origin,
        corpus: memory.corpus,
        tags: memory.tags,
        createdAt: memory.createdAt,
        evidenceRecordIds,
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
      });
    }

    const decisionViews: ResumeDecisionView[] = decisions.map((entry) => ({
      candidateId: entry.candidateId,
      decision: entry.decision,
      actor: entry.actor,
      ...(entry.memoryId === undefined ? {} : { memoryId: entry.memoryId }),
      createdAt: entry.createdAt,
      ...(entry.decidedAt === undefined ? {} : { decidedAt: entry.decidedAt }),
    }));

    const openThreads = linkedMemories
      .filter((memory) => memory.type === 'unresolved_work')
      .map((memory) => ({ memoryId: memory.id, title: memory.title, summary: memory.summary }));

    const unknowns: string[] = [];
    if (session.understandingStatus === 'pending') {
      unknowns.push('Session is not yet understood; curated topic summaries are unavailable.');
    } else if (session.understandingStatus === 'failed') {
      unknowns.push('Session understanding failed; topic summaries are unavailable.');
    }
    if (linkedMemories.length === 0) {
      unknowns.push('No memories cite this session as evidence.');
    }
    if (decisions.length === 0) {
      unknowns.push('No human decisions recorded for this session.');
    }
    const outcomes = new Set(decisions.map((entry) => entry.decision));
    if (outcomes.size > 1) {
      unknowns.push(
        'Session has mixed decision outcomes; see the decisions list — no automatic reconciliation applied.',
      );
    }
    const superseded = linkedMemories.filter((memory) => memory.status === 'superseded');
    if (superseded.length > 0) {
      unknowns.push(
        `${superseded.length} linked memor${superseded.length === 1 ? 'y is' : 'ies are'} superseded; ` +
        'current versions must be resolved via supersedes relationships, not assumed.',
      );
    }

    return {
      readOnly: true,
      generatedAt: new Date().toISOString(),
      session: {
        id: session.id,
        projectId: session.projectId,
        title: session.title,
        kind: session.kind,
        startedAt: session.startedAt,
        ...(session.endedAt === undefined ? {} : { endedAt: session.endedAt }),
        understandingStatus: session.understandingStatus,
        ...(session.originTool === undefined ? {} : { originTool: session.originTool }),
        recordCount: records.length,
      },
      reconstruction,
      linkedMemories,
      decisions: decisionViews,
      openThreads,
      unknowns,
    };
  }
}
