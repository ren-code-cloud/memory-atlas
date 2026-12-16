/**
 * Records human decisions at the governance boundary.
 * Approval extracts a canonical Memory before recording the decision;
 * rejected/deferred decisions create no Memory. AI analysis is advisory.
 */
import type {
  MemoryDecision,
  MemoryDecisionRecord,
  MemoryAtlasStore,
} from '../ports';
import { createHash } from 'node:crypto';
import { MEMORY_DECISIONS } from '../ports';
import type { Memory } from '../../../../src/domain';
import { ConflictError, NotFoundError, ValidationError } from '../errors';
import { MemoryExtractionService } from './memoryExtractionService';
import { jsonEquivalent } from './jsonComparison';
import { deriveTopicId, fingerprintSourceRecords } from './topicKnowledgeArtifact';
import { isSemanticRecord } from './sessionCurationService';
import { newMemoryDecisionId } from '../../infrastructure/database/repositories/memoryDecisionRepository';

export const DECISION_NOTE_MAX_CHARS = 500;

/** Default pending-proposal review window: 7 days. Overridable via PROPOSAL_TTL_MS. */
export const DEFAULT_PROPOSAL_TTL_MS = 7 * 24 * 60 * 60 * 1000;

export function proposalTtlMsFromEnv(env: NodeJS.ProcessEnv = process.env): number {
  const raw = env.PROPOSAL_TTL_MS;
  if (raw === undefined || raw === '') return DEFAULT_PROPOSAL_TTL_MS;
  const parsed = Number(raw);
  if (!Number.isInteger(parsed) || parsed < 1) {
    throw new Error('PROPOSAL_TTL_MS must be a positive integer of milliseconds');
  }
  return parsed;
}

export interface DecisionServiceOptions {
  /** Pending-proposal time-to-live in milliseconds. Defaults to env-derived value. */
  proposalTtlMs?: number;
  /** Clock override for deterministic tests. Defaults to Date.now. */
  now?: () => number;
}

export interface ExpireStaleSummary {
  checkedAt: string;
  ttlMs: number;
  checked: number;
  expired: MemoryDecisionRecord[];
}

export interface DecisionInput {
  candidateId: unknown;
  decision: unknown;
  actor?: unknown;
  note?: unknown;
  /** REQUIRED for approvals: the fully-formed proposal for the authorized path. */
  proposal?: unknown;
  artifact?: unknown;
}

export interface DecisionResult {
  decision: MemoryDecisionRecord;
  /** Present only for approved decisions: the canonical Memory that resulted. */
  memory?: Memory;
}

export class MemoryDecisionService {
  constructor(
    private readonly store: MemoryAtlasStore,
    private readonly decisions: {
      insert(record: MemoryDecisionRecord): Promise<void>;
      listForSession(sessionId: string): Promise<MemoryDecisionRecord[]>;
      listForExternalRef(externalRef: string): Promise<MemoryDecisionRecord[]>;
      registerExternalProposal?(record: MemoryDecisionRecord): Promise<MemoryDecisionRecord>;
      markExternalProposalPresented?(externalRef: string, candidateId: string, proposalVersion: number): Promise<boolean>;
      listPendingForExternalSession?(sessionId: string): Promise<MemoryDecisionRecord[]>;
      settleExternalProposal?(record: MemoryDecisionRecord, expectedVersion: number): Promise<MemoryDecisionRecord | null>;
      expirePendingProposal?(id: string, decidedAt: string): Promise<MemoryDecisionRecord | null>;
      listPendingExternal?(limit: number): Promise<MemoryDecisionRecord[]>;
    },
    private readonly extraction: MemoryExtractionService,
    private readonly options: DecisionServiceOptions = {},
  ) {}

  private proposalTtlMs(): number {
    const ttl = this.options.proposalTtlMs ?? proposalTtlMsFromEnv();
    if (!Number.isInteger(ttl) || ttl < 1) {
      throw new Error('proposalTtlMs must be a positive integer of milliseconds');
    }
    return ttl;
  }

  private nowMs(): number {
    return this.options.now?.() ?? Date.now();
  }

  /** A pending proposal older than the TTL is stale: it may never approve. */
  isProposalStale(createdAt: string, nowMs?: number): boolean {
    const created = Date.parse(createdAt);
    if (!Number.isFinite(created)) return false;
    return (nowMs ?? this.nowMs()) - created > this.proposalTtlMs();
  }

  async decide(sessionId: unknown, input: {
    candidateId: unknown;
    decision: unknown;
    actor?: unknown;
    note?: unknown;
    proposal?: unknown;
    artifact?: unknown;
  }): Promise<DecisionResult> {
    if (typeof sessionId !== 'string' || sessionId.trim().length === 0) {
      throw new ValidationError('sessionId must be a non-empty string');
    }
    const candidateId = typeof input.candidateId === 'string' && input.candidateId.trim().length > 0
      ? input.candidateId.trim()
      : undefined;
    if (!candidateId) {
      throw new ValidationError('candidateId must be a non-empty string');
    }
    if (candidateId.length > 64) {
      throw new ValidationError('candidateId must be at most 64 characters');
    }
    const decision = typeof input.decision === 'string'
      ? (MEMORY_DECISIONS.find((entry) => entry === (input.decision as MemoryDecision)) ?? undefined)
      : undefined;
    if (!decision) {
      throw new ValidationError(
        `Unknown decision "${String(input.decision)}"; expected one of: ${MEMORY_DECISIONS.join(', ')}`,
      );
    }
    // Human decisions only; AI analysis cannot authorize mutation.
    if (input.actor !== 'human') {
      throw new ValidationError(
        `actor must be 'human' (got "${String(input.actor)}"); AI providers cannot authorize canonical mutation`,
      );
    }
    const actor = 'human' as const;

    // The delivery context must be a real archived session.
    const session = await this.store.sessions.getById(sessionId);
    if (!session) throw new NotFoundError('Session', sessionId);

    // Bounded optional note (rejected, never silently truncated).
    let note: string | undefined;
    if (input.note !== undefined && input.note !== null) {
      if (typeof input.note !== 'string') throw new ValidationError('note must be a string');
      const trimmed = input.note.trim();
      if (trimmed.length === 0) note = undefined;
      else if (trimmed.length > DECISION_NOTE_MAX_CHARS) {
        throw new ValidationError(`note exceeds ${DECISION_NOTE_MAX_CHARS} characters`);
      } else note = trimmed;
    }

    if (decision === 'approved') {
      if (typeof input.proposal !== 'object' || input.proposal === null || Array.isArray(input.proposal)) {
        throw new ValidationError('approved decisions require the fully-formed memory proposal');
      }
      const proposal = await this.extraction.prepare(input.proposal as Memory);
      this.assertApprovalContext(sessionId, session, proposal);
      await this.assertArtifactContext(sessionId, proposal, input.artifact);
      const existingDecision = (await this.decisions.listForSession(sessionId)).find((entry) =>
        entry.candidateId === candidateId && entry.decision === decision && entry.actor === actor,
      );
      if (existingDecision) {
        const existingMemory = existingDecision.memoryId
          ? await this.store.memories.getById(existingDecision.memoryId)
          : null;
        if (!existingMemory || !equivalentMemory(existingMemory, proposal)) {
          throw new ConflictError('candidate already has a different approved Memory');
        }
        return { decision: existingDecision, memory: existingMemory };
      }

      const record = this.buildDecision(candidateId, sessionId, decision, actor, note, proposal.id);
      const saveWithDecision = this.store.memories.saveWithDecision;
      if (!saveWithDecision) {
        throw new ConflictError('Atomic Memory approval storage is unavailable');
      }
      const recorded = await saveWithDecision.call(this.store.memories, proposal, record);
      if (
        recorded.candidateId !== record.candidateId ||
        recorded.sessionId !== record.sessionId ||
        recorded.decision !== record.decision ||
        recorded.actor !== record.actor ||
        recorded.memoryId !== proposal.id
      ) {
        throw new ConflictError('decision identity resolved to a different Memory');
      }
      const memory = await this.store.memories.getById(proposal.id);
      if (!memory) throw new ConflictError('approved Memory was not durable after commit');
      return { decision: recorded, memory };
    }

    // Rejected and deferred decisions carry no proposal and create no Memory.
    if (input.proposal !== undefined && input.proposal !== null) {
      throw new ValidationError(`${decision} decisions must not carry a memory proposal`);
    }
    if (input.artifact !== undefined && input.artifact !== null) {
      throw new ValidationError(`${decision} decisions must not carry a topic artifact`);
    }
    const recorded = await this.recordAfterMutation(candidateId, sessionId, decision, actor, note, undefined);
    return { decision: recorded };
  }

  /**
   * Human decision for a conversation retained by an external agent such as
   * OpenCode. The external reference is provenance only; raw conversation
   * records are never copied into the Atlas archive.
   */
  async decideExternal(externalRef: unknown, input: {
    candidateId: unknown;
    decision: unknown;
    actor?: unknown;
    note?: unknown;
    proposal?: unknown;
    proposalVersion?: unknown;
  }): Promise<DecisionResult> {
    if (typeof externalRef !== 'string' || !/^opencode:\/\//i.test(externalRef) ||
        externalRef.length > 2_000 || /\s/.test(externalRef)) {
      throw new ValidationError('externalRef must be a bounded OpenCode session reference');
    }
    const candidateId = typeof input.candidateId === 'string' ? input.candidateId.trim() : '';
    if (!candidateId || candidateId.length > 64) {
      throw new ValidationError('candidateId must be a non-empty string of at most 64 characters');
    }
    const decision = typeof input.decision === 'string'
      ? (MEMORY_DECISIONS.find((entry) => entry === input.decision) ?? undefined)
      : undefined;
    if (!decision) throw new ValidationError(`Unknown decision; expected: ${MEMORY_DECISIONS.join(', ')}`);
    if (input.actor !== 'human') {
      throw new ValidationError('only a human decision can authorize a Memory write');
    }
    const note = parseDecisionNote(input.note);
    const priorDecision = (await this.decisions.listForExternalRef(externalRef)).find((entry) =>
      entry.candidateId === candidateId && entry.actor === 'human');
    if (priorDecision && priorDecision.decision !== 'pending' && priorDecision.decision !== decision) {
      throw new ConflictError(`candidate already has a ${priorDecision.decision} decision`);
    }
    // Staleness gate: a pending proposal past its TTL can never settle, no
    // matter which decision is attempted. Expire it first so the audit shows
    // why, then refuse. Expiry never approves and never creates a Memory.
    if (priorDecision?.decision === 'pending' && this.isProposalStale(priorDecision.createdAt)) {
      await this.expirePendingRow(priorDecision);
      throw new ConflictError(
        'proposal expired before a decision was recorded; no approval was granted and no Memory was created',
      );
    }

    const proposalVersion = input.proposalVersion;
    if (proposalVersion !== undefined && (typeof proposalVersion !== 'number' ||
        !Number.isInteger(proposalVersion) || proposalVersion < 1)) {
      throw new ValidationError('proposalVersion must be a positive integer');
    }
    if (priorDecision?.decision === 'pending') {
      if (proposalVersion !== priorDecision.proposalVersion) {
        throw new ConflictError('the displayed proposal version is no longer pending');
      }
      if (decision === 'approved') {
        if (!priorDecision.proposal || typeof input.proposal !== 'object' || input.proposal === null ||
            Array.isArray(input.proposal)) {
          throw new ConflictError('the pending proposal could not be verified');
        }
        const candidate = await this.extraction.prepare(input.proposal as Memory);
        if (!equivalentMemory(candidate, priorDecision.proposal)) {
          throw new ConflictError('approval content does not match the displayed proposal version');
        }
      } else if (input.proposal !== undefined && input.proposal !== null) {
        throw new ValidationError(`${decision} decisions must not carry a memory proposal`);
      }
    }

    if (decision === 'approved') {
      if (typeof input.proposal !== 'object' || input.proposal === null || Array.isArray(input.proposal)) {
        throw new ValidationError('approved decisions require the reviewed memory proposal');
      }
      const proposal = await this.extraction.prepare(input.proposal as Memory);
      if (proposal.status !== 'active' || (proposal.corpus ?? 'canonical') !== 'canonical') {
        throw new ValidationError('approved Memory must be active canonical knowledge');
      }
      if (proposal.sources.length === 0 || proposal.sources.some((source) =>
        source.kind !== 'external' || source.externalRef !== externalRef)) {
        throw new ValidationError('approved Memory sources must point only to the reviewed OpenCode session');
      }
      if (priorDecision) {
        if (priorDecision.decision === 'pending') {
          // SaveWithDecision atomically advances this durable proposal row to
          // approved while saving the canonical Memory and its provenance.
        } else {
        const prior = priorDecision.memoryId ? await this.store.memories.getById(priorDecision.memoryId) : null;
        if (!prior || !equivalentMemory(prior, proposal)) {
          throw new ConflictError('candidate already has a different approved Memory');
        }
        return { decision: priorDecision, memory: prior };
        }
      }
      // When advancing a durable pending proposal, reuse its row identity so the
      // returned decision matches the settled ledger row. Generating a fresh id
      // here would diverge from the UPDATE … WHERE pending row that
      // saveWithDecision advances atomically with the Memory insert.
      const record: MemoryDecisionRecord = {
        id: priorDecision?.decision === 'pending' ? priorDecision.id : newMemoryDecisionId(),
        candidateId, externalRef, decision, actor: 'human',
        ...(note === undefined ? {} : { note }), memoryId: proposal.id,
        ...(proposalVersion === undefined ? {} : { proposalVersion }),
        proposal,
        createdAt: priorDecision?.createdAt ?? new Date().toISOString(),
        decidedAt: new Date().toISOString(),
      };
      const saveWithDecision = this.store.memories.saveWithDecision;
      if (!saveWithDecision) throw new ConflictError('Atomic Memory approval storage is unavailable');
      const recorded = await saveWithDecision.call(this.store.memories, proposal, record);
      const memory = await this.store.memories.getById(proposal.id);
      if (!memory || recorded.candidateId !== candidateId || recorded.externalRef !== externalRef ||
          recorded.decision !== 'approved' || recorded.actor !== 'human' || recorded.memoryId !== proposal.id ||
          !equivalentMemory(memory, proposal)) {
        throw new ConflictError('approved Memory was not durable with the expected provenance');
      }
      return { decision: recorded, memory };
    }

    if (input.proposal !== undefined && input.proposal !== null) {
      throw new ValidationError(`${decision} decisions must not carry a memory proposal`);
    }
    if (priorDecision && priorDecision.decision !== 'pending') return { decision: priorDecision };
    const record: MemoryDecisionRecord = {
      id: newMemoryDecisionId(), candidateId, externalRef, decision, actor: 'human',
      ...(note === undefined ? {} : { note }),
      ...(priorDecision?.proposal === undefined ? {} : { proposal: priorDecision.proposal }),
      ...(proposalVersion === undefined ? {} : { proposalVersion }),
      createdAt: priorDecision?.createdAt ?? new Date().toISOString(),
      decidedAt: new Date().toISOString(),
    };
    if (priorDecision?.decision === 'pending' && this.decisions.settleExternalProposal &&
        typeof proposalVersion === 'number') {
      const settled = await this.decisions.settleExternalProposal(record, proposalVersion);
      if (settled) return { decision: settled };
      const latest = (await this.decisions.listForExternalRef(externalRef)).find((entry) =>
        entry.candidateId === candidateId && entry.actor === 'human');
      if (latest?.decision === decision) return { decision: latest };
      throw new ConflictError('proposal was already decided or replaced');
    }
    try {
      await this.decisions.insert(record);
    } catch (error) {
      const message = (error as Error).message ?? '';
      if (!isDuplicateKey(error, message)) throw error;
      const recovered = (await this.decisions.listForExternalRef(externalRef)).find((entry) =>
        entry.candidateId === candidateId && entry.actor === 'human');
      if (recovered?.decision === decision) return { decision: recovered };
      if (recovered) throw new ConflictError(`candidate already has a ${recovered.decision} decision`);
      throw new ConflictError('decision outcome could not be reconciled after a duplicate write');
    }
    return { decision: record };
  }

  /**
   * Transitions one pending row to terminal `expired`, preserving its
   * proposal, context, and audit trail. Idempotent: non-pending rows and
   * concurrent double-expiry resolve to a terminal outcome, never an error
   * that could mask settlement. Never creates a Memory.
   */
  private async expirePendingRow(pending: MemoryDecisionRecord): Promise<MemoryDecisionRecord | null> {
    if (pending.decision !== 'pending') return null;
    if (!this.decisions.expirePendingProposal) {
      throw new ConflictError('durable proposal expiry storage is unavailable');
    }
    const decidedAt = new Date(this.nowMs()).toISOString();
    return this.decisions.expirePendingProposal(pending.id, decidedAt);
  }

  /**
   * Explicit staleness sweep. Expires every pending external proposal older
   * than the TTL (optionally scoped to one externalRef). Safe to repeat and
   * safe across restarts: already-terminal rows are skipped, and each expiry
   * is a single conditional UPDATE.
   */
  async expireStaleProposals(input?: {
    externalRef?: unknown;
    limit?: unknown;
  }): Promise<ExpireStaleSummary> {
    const checkedAt = new Date(this.nowMs()).toISOString();
    const ttlMs = this.proposalTtlMs();
    let limit = 500;
    if (input?.limit !== undefined) {
      if (typeof input.limit !== 'number' || !Number.isInteger(input.limit) || input.limit < 1) {
        throw new ValidationError('limit must be a positive integer');
      }
      limit = input.limit;
    }
    let pending: MemoryDecisionRecord[];
    if (input?.externalRef !== undefined) {
      if (typeof input.externalRef !== 'string' || input.externalRef.length === 0) {
        throw new ValidationError('externalRef must be a non-empty string');
      }
      pending = (await this.decisions.listForExternalRef(input.externalRef))
        .filter((entry) => entry.decision === 'pending');
    } else {
      if (!this.decisions.listPendingExternal) {
        throw new ConflictError('pending proposal listing is unavailable');
      }
      pending = await this.decisions.listPendingExternal(limit);
    }
    const expired: MemoryDecisionRecord[] = [];
    for (const row of pending.slice(0, limit)) {
      if (!this.isProposalStale(row.createdAt)) continue;
      const settled = await this.expirePendingRow(row);
      // A concurrent settler may have decided first: re-read to report truth.
      const latest = settled ?? (await this.decisions.listForExternalRef(row.externalRef ?? '')).find(
        (entry) => entry.candidateId === row.candidateId && entry.actor === 'human');
      if (latest && latest.decision !== 'pending') expired.push(latest);
    }
    return { checkedAt, ttlMs, checked: Math.min(pending.length, limit), expired };
  }

  async registerExternalProposal(input: {
    externalRef: unknown;
    candidateId: unknown;
    proposal: unknown;
    proposalContext: unknown;
    artifact?: unknown;
  }): Promise<MemoryDecisionRecord> {
    if (!this.decisions.registerExternalProposal) {
      throw new ConflictError('durable external proposal storage is unavailable');
    }
    const externalRef = input.externalRef;
    if (typeof externalRef !== 'string' || !/^opencode:\/\/session\/[A-Za-z0-9_-]+\/task\/\d+-\d+$/i.test(externalRef) ||
        externalRef.length > 2_000) throw new ValidationError('externalRef is not a valid OpenCode task reference');
    const candidateId = input.candidateId;
    if (typeof candidateId !== 'string' || !/^[a-f0-9]{64}$/i.test(candidateId)) {
      throw new ValidationError('candidateId must be a SHA-256 proposal identity');
    }
    if (typeof input.proposal !== 'object' || input.proposal === null || Array.isArray(input.proposal)) {
      throw new ValidationError('proposal must be a memory object');
    }
    const proposal = await this.extraction.prepare(input.proposal as Memory);
    if (proposal.status !== 'active' || (proposal.corpus ?? 'canonical') !== 'canonical' ||
        proposal.sources.length === 0 || proposal.sources.some((source) =>
          source.kind !== 'external' || source.externalRef !== externalRef)) {
      throw new ValidationError('proposal must be active canonical knowledge with matching OpenCode provenance');
    }
    const expectedIdentity = createHash('sha256').update(JSON.stringify({
      sourceIdentity: externalRef,
      title: proposal.title,
      summary: proposal.summary,
      content: proposal.content,
      scope: proposal.scope,
      projectId: proposal.projectId,
    })).digest('hex');
    if (candidateId !== expectedIdentity) throw new ValidationError('candidateId does not match the immutable proposal content');
    if (typeof input.proposalContext !== 'object' || input.proposalContext === null || Array.isArray(input.proposalContext)) {
      throw new ValidationError('proposalContext must contain the native approval binding');
    }
    const context = input.proposalContext as Record<string, unknown>;
    if (!Number.isInteger(context.seqFirst) || (context.seqFirst as number) < 0 ||
        !Number.isInteger(context.seqLastExclusive) || (context.seqLastExclusive as number) <= (context.seqFirst as number) ||
        typeof context.taskFingerprint !== 'string' || !/^[a-f0-9]{64}$/i.test(context.taskFingerprint) ||
        typeof context.assessmentFingerprint !== 'string' || context.assessmentFingerprint.length === 0 ||
        !Number.isInteger(context.assessmentVersion) || (context.assessmentVersion as number) < 1 ||
        (context.supersedesCandidateId !== undefined &&
          (typeof context.supersedesCandidateId !== 'string' || !/^[a-f0-9]{64}$/i.test(context.supersedesCandidateId)))) {
      throw new ValidationError('proposalContext has an invalid task/question binding');
    }
    let artifact: Record<string, unknown> | undefined;
    if (input.artifact !== undefined && input.artifact !== null) {
      if (typeof input.artifact !== 'object' || Array.isArray(input.artifact)) {
        throw new ValidationError('artifact must be a topic artifact reference');
      }
      artifact = input.artifact as Record<string, unknown>;
    }
    const proposalContext = { ...context, ...(artifact ? { artifact } : {}) };
    const existing = (await this.decisions.listForExternalRef(externalRef)).find((entry) =>
      entry.candidateId === candidateId && entry.actor === 'human');
    if (existing) {
      if (existing.decision !== 'pending') return existing;
      // Replay compares values, not serialization artifacts: PG jsonb re-keys
      // stored objects, so key-order-sensitive stringify comparisons make
      // identical replays conflict (contract: same content + binding returns
      // the existing row).
      if (!equivalentMemory(existing.proposal as Memory, proposal) ||
          !jsonEquivalent(existing.proposalContext, proposalContext)) {
        throw new ConflictError('proposal identity already exists with different content or task binding');
      }
      return existing;
    }
    const record: MemoryDecisionRecord = {
      id: newMemoryDecisionId(), candidateId, externalRef, decision: 'pending', actor: 'human',
      proposal, proposalContext,
      createdAt: new Date().toISOString(),
    };
    return this.decisions.registerExternalProposal(record);
  }

  async markExternalProposalPresented(externalRef: unknown, candidateId: unknown, proposalVersion: unknown): Promise<boolean> {
    if (typeof externalRef !== 'string' || typeof candidateId !== 'string' || typeof proposalVersion !== 'number' ||
        !Number.isInteger(proposalVersion) || proposalVersion < 1 || !this.decisions.markExternalProposalPresented) return false;
    return this.decisions.markExternalProposalPresented(externalRef, candidateId, proposalVersion);
  }

  async listPendingForExternalSession(sessionId: unknown): Promise<MemoryDecisionRecord[]> {
    if (typeof sessionId !== 'string' || !/^ses_[A-Za-z0-9_-]+$/.test(sessionId) ||
        !this.decisions.listPendingForExternalSession) throw new ValidationError('sessionId must be an OpenCode session id');
    return this.decisions.listPendingForExternalSession(sessionId);
  }

  private assertApprovalContext(sessionId: string, session: { projectId: string | null }, memory: Memory): void {
    if (memory.status !== 'active') {
      throw new ValidationError('approved Memory must be active');
    }
    if (memory.corpus === 'fixture') {
      throw new ValidationError('approved Memory must be canonical, not fixture data');
    }
    if (session.projectId === null) {
      if (memory.scope !== 'global' || memory.projectId !== null) {
        throw new ValidationError('approved Memory scope must match the decision session');
      }
    } else if (memory.scope !== 'project' || memory.projectId !== session.projectId) {
      throw new ValidationError('approved Memory project must match the decision session');
    }
    const rawSources = memory.sources.filter((source) => source.kind === 'raw_record');
    if (rawSources.length === 0) {
      throw new ValidationError('approved Memory must cite raw evidence from the decision session');
    }
    if (rawSources.some((source) => source.sessionId !== sessionId)) {
      throw new ValidationError('approved Memory evidence must belong to the decision session');
    }
  }

  private async assertArtifactContext(sessionId: string, memory: Memory, value: unknown): Promise<void> {
    if (value === undefined || value === null) return;
    if (typeof value !== 'object' || value === null || Array.isArray(value)) {
      throw new ValidationError('approved decisions may carry only a valid topic artifact reference');
    }
    const artifact = value as {
      topicId?: unknown;
      artifactId?: unknown;
      sourceRecordIds?: unknown;
      sourceFingerprint?: unknown;
      documentHash?: unknown;
      artifactVersion?: unknown;
    };
    if (
      typeof artifact.topicId !== 'string' || !/^[a-f0-9]{64}$/i.test(artifact.topicId) ||
      typeof artifact.artifactId !== 'string' || !/^[a-f0-9]{64}$/i.test(artifact.artifactId) ||
      typeof artifact.sourceFingerprint !== 'string' || !/^[a-f0-9]{64}$/i.test(artifact.sourceFingerprint) ||
      typeof artifact.documentHash !== 'string' || !/^[a-f0-9]{64}$/i.test(artifact.documentHash) ||
      !Number.isInteger(artifact.artifactVersion) || (artifact.artifactVersion as number) < 1 ||
      !Array.isArray(artifact.sourceRecordIds) || artifact.sourceRecordIds.length === 0 ||
      artifact.sourceRecordIds.some((entry) => typeof entry !== 'string' || entry.length === 0)
    ) {
      throw new ValidationError('topic artifact reference is malformed');
    }
    const sourceRecordIds = [...new Set(artifact.sourceRecordIds as string[])];
    if (sourceRecordIds.length !== artifact.sourceRecordIds.length) {
      throw new ValidationError('topic artifact sourceRecordIds must be unique');
    }
    const proposalRecordIds = new Set(
      memory.sources
        .filter((source) => source.kind === 'raw_record' && source.recordId !== undefined)
        .map((source) => source.recordId as string),
    );
    if (proposalRecordIds.size !== sourceRecordIds.length || sourceRecordIds.some((id) => !proposalRecordIds.has(id))) {
      throw new ValidationError('topic artifact sources must exactly match approved Memory evidence');
    }
    const records = await this.store.rawRecords.listBySession(sessionId);
    const byId = new Map(records.map((record) => [record.id, record]));
    const sourceRecords = sourceRecordIds.map((id) => {
      const record = byId.get(id);
      if (!record || !isSemanticRecord(record)) {
        throw new ValidationError('topic artifact sources must be semantic records from the decision session');
      }
      return {
        id: record.id,
        sequence: record.sequence,
        author: record.author,
        occurredAt: record.occurredAt,
        content: record.content,
      };
    });
    sourceRecords.sort((left, right) => left.sequence - right.sequence);
    if (deriveTopicId(sessionId, sourceRecords.map((record) => record.id)) !== artifact.topicId) {
      throw new ValidationError('topic artifact id does not match its session evidence boundary');
    }
    if (fingerprintSourceRecords(sourceRecords) !== artifact.sourceFingerprint) {
      throw new ValidationError('topic artifact source fingerprint does not match archived evidence');
    }
  }

  private buildDecision(
    candidateId: string,
    sessionId: string,
    decision: MemoryDecision,
    actor: 'human' | 'agent' | 'system',
    note: string | undefined,
    memoryId: string | undefined,
  ): MemoryDecisionRecord {
    return {
      id: newMemoryDecisionId(),
      candidateId,
      sessionId,
      decision,
      actor,
      ...(note !== undefined ? { note } : {}),
      ...(memoryId !== undefined ? { memoryId } : {}),
      createdAt: new Date().toISOString(),
    };
  }

  /** Records the decision after a successful canonical mutation. */
  private async recordAfterMutation(
    candidateId: string,
    sessionId: string,
    decision: MemoryDecision,
    actor: 'human' | 'agent' | 'system',
    note: string | undefined,
    memoryId: string | undefined,
  ): Promise<MemoryDecisionRecord> {
    const existing = (await this.decisions.listForSession(sessionId)).find((entry) =>
      entry.candidateId === candidateId && entry.decision === decision && entry.actor === actor,
    );
    if (existing) return existing;
    return this.insertDecision(candidateId, sessionId, decision, actor, note, memoryId, true);
  }

  private async insertDecision(
    candidateId: string,
    sessionId: string,
    decision: MemoryDecision,
    actor: 'human' | 'agent' | 'system',
    note: string | undefined,
    memoryId: string | undefined,
    tolerant: boolean,
  ): Promise<MemoryDecisionRecord> {
    const record: MemoryDecisionRecord = {
      id: newMemoryDecisionId(),
      candidateId,
      sessionId,
      decision,
      actor,
      ...(note !== undefined ? { note } : {}),
      ...(memoryId !== undefined ? { memoryId } : {}),
      createdAt: new Date().toISOString(),
    };
    try {
      await this.decisions.insert(record);
    } catch (error) {
      const message = (error as Error).message ?? '';
      if (isDuplicateKey(error, message)) {
        if (tolerant) {
          // Reuse the existing decision row for an idempotent retry.
          const listed = await this.decisions.listForSession(sessionId);
          const existing = listed.find(
            (entry) => entry.candidateId === candidateId && entry.decision === decision && entry.actor === actor);
          if (existing) return existing;
        }
        throw new ConflictError(
          `decision already recorded for candidate=${candidateId} decision=${decision} actor=${actor}`,
        );
      }
      throw error;
    }
    return record;
  }

  async listForSession(sessionId: unknown): Promise<MemoryDecisionRecord[]> {
    if (typeof sessionId !== 'string' || sessionId.trim().length === 0) {
      throw new ValidationError('sessionId must be a non-empty string');
    }
    const session = await this.store.sessions.getById(sessionId);
    if (!session) throw new NotFoundError('Session', sessionId);
    return this.decisions.listForSession(sessionId);
  }
}

function isDuplicateKey(error: unknown, message: string): boolean {
  return (typeof error === 'object' && error !== null && (error as { code?: unknown }).code === '23505') ||
    /duplicate key/i.test(message);
}

function equivalentMemory(left: Memory, right: Memory): boolean {
  // Value equality over the canonical form. Deep comparison is required at
  // the source objects: storage may re-key nested objects without changing
  // them.
  return jsonEquivalent(canonicalMemory(left), canonicalMemory(right));
}

function parseDecisionNote(value: unknown): string | undefined {
  if (value === undefined || value === null) return undefined;
  if (typeof value !== 'string') throw new ValidationError('note must be a string');
  const trimmed = value.trim();
  if (trimmed.length === 0) return undefined;
  if (trimmed.length > DECISION_NOTE_MAX_CHARS) {
    throw new ValidationError(`note exceeds ${DECISION_NOTE_MAX_CHARS} characters`);
  }
  return trimmed;
}

function canonicalMemory(memory: Memory): Record<string, unknown> {
  return {
    id: memory.id,
    type: memory.type,
    scope: memory.scope,
    projectId: memory.projectId,
    featureIds: [...memory.featureIds].sort(),
    title: memory.title,
    content: memory.content,
    summary: memory.summary,
    importance: memory.importance,
    confidence: memory.confidence,
    status: memory.status,
    origin: memory.origin,
    corpus: memory.corpus ?? 'canonical',
    sources: [...memory.sources].sort((a, b) => a.id.localeCompare(b.id)),
    tags: [...memory.tags].map((tag) => tag.trim().toLowerCase().replace(/\s+/g, ' ')).sort(),
    createdAt: memory.createdAt,
    updatedAt: memory.updatedAt,
    knowledgeEffectiveAt: memory.knowledgeEffectiveAt ?? null,
  };
}
