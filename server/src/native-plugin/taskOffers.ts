/**
 * PHASE 16 STAGE 2C — task capture-choice workflow (offer/decision state).
 *
 * A pure module: no network, no database, no filesystem, no LLM calls, no
 * clock. It tracks what the developer decided for each task-boundary
 * candidate inside one process lifetime, keyed by candidate fingerprint.
 *
 * Separation of concerns (all in-memory):
 *  - DECISION state (offered / capture-requested / handled-only / deferred)
 *    records the developer's choice. It never triggers work by itself.
 *  - EXECUTION state (executing / done / failed) records understanding runs.
 *    A retry re-invokes only through an explicit later command.
 *
 * Capture decisions are NOT memory-governance decisions: choosing "capture
 * and understand" never approves a Memory. Human approval through the existing
 * decision path remains the only route to canonical Memory.
 *
 * Process restart discards all state by design (documented limitation).
 * Durable choice persistence belongs to a later stage, if ever required.
 */
import type { TaskCandidate } from './taskBoundary';
import type { TaskAssessmentState } from './taskAssessment';

/** Approved command verbs. `done` is a boundary marker, not a decision. */
export type AtlasCommandVerb = 'done' | 'capture' | 'only' | 'later' | 'no' | 'status';

export interface ParsedAtlasCommand {
  verb: AtlasCommandVerb;
}

/**
 * Strict whole-message command grammar. The ENTIRE trimmed message must be
 * `/atlas <verb>` with nothing else before it; trailing text after the verb
 * is accepted and ignored (never stored — command arguments are intentionally
 * unsupported so user content cannot enter decision state). Case-insensitive,
 * whitespace-tolerant. Quoted, explanatory, or multi-sentence mentions can
 * never match because they are not the whole message.
 */
const COMMAND_PATTERN = /^\/atlas\s+(done|capture|only|later|no|status)(?:\s|$)/i;

export function parseAtlasCommand(text: string): ParsedAtlasCommand | null {
  if (typeof text !== 'string') return null;
  const match = COMMAND_PATTERN.exec(text.trim());
  if (match === null) return null;
  const verb = match[1].toLowerCase() as AtlasCommandVerb;
  return { verb };
}

/** Developer-visible decision state for one candidate. */
export type OfferDecision =
  | 'pending'
  | 'offered'
  | 'capture-requested'
  | 'handled-only'
  | 'deferred'
  | 'stale';

/** Understanding-run state for one candidate. */
export type ExecutionState = 'none' | 'executing' | 'done' | 'failed';

export interface OfferRecord {
  fingerprint: string;
  sessionId: string;
  seqFirst: number;
  seqLastExclusive: number;
  signal: TaskCandidate['signal'];
  explicit: boolean;
  reportedOutcome: TaskCandidate['reportedOutcome'];
  decision: OfferDecision;
  execution: ExecutionState;
  /** Set when execution failed; cleared when a later command re-triggers. */
  lastError?: string;
  /** True once surfaced through the offer drain (log/status path). */
  surfaced: boolean;
  /**
   * Assessment this decision was bound to (fingerprint + version at decide
   * time). Audit trail only: execution still uses the frozen range above, so
   * a later reopen never rewrites what was approved.
   */
  decidedAssessment?: { fingerprint: string; version: number };
}

/** Live assessment state attached at status-build time (never stored here). */
export interface AssessmentRefView {
  state: TaskAssessmentState;
  version: number;
}

/** Compact, metadata-only view for status output. Never record content. */
export interface OfferStatusView {
  fingerprint: string;
  range: string;
  seqFirst: number;
  seqLastExclusive: number;
  signal: string;
  explicit: boolean;
  reportedOutcome: string;
  decision: OfferDecision;
  execution: ExecutionState;
  /** Current assessment for this task range, when one exists. */
  assessment: AssessmentRefView | null;
  /** Assessment snapshot bound at decide time, when decided. */
  decidedAssessment: { fingerprint: string; version: number } | null;
}

export type CommandOutcome =
  | { acted: false; reason: 'not-a-command' }
  | { acted: false; reason: 'no-pending-candidate' }
  | { acted: true; action: 'boundary-noted' }
  | { acted: true; action: 'capture-requested'; fingerprint: string }
  | { acted: true; action: 'handled-only'; fingerprint: string }
  | { acted: true; action: 'deferred'; fingerprint: string; via: 'later' | 'no' }
  | { acted: true; action: 'status'; offers: OfferStatusView[] };

function toStatusView(record: OfferRecord): OfferStatusView {
  return {
    fingerprint: record.fingerprint.slice(0, 12),
    range: `[${record.seqFirst}, ${record.seqLastExclusive})`,
    seqFirst: record.seqFirst,
    seqLastExclusive: record.seqLastExclusive,
    signal: record.signal,
    explicit: record.explicit,
    reportedOutcome: record.reportedOutcome,
    decision: record.decision,
    execution: record.execution,
    assessment: null,
    decidedAssessment: record.decidedAssessment === undefined
      ? null
      : {
        fingerprint: record.decidedAssessment.fingerprint.slice(0, 12),
        version: record.decidedAssessment.version,
      },
  };
}

/**
 * Transient per-session offer/decision engine. All methods are total and
 * synchronous; the engine never touches capture buffers, storage, or network.
 * Callers bind one engine per session and always pass that session's id, so a
 * fingerprint from another session can never act here.
 */
export class TaskOfferEngine {
  private readonly offers = new Map<string, OfferRecord>();

  /** Registers detector candidates as pending (idempotent by fingerprint). */
  noteCandidates(sessionId: string, candidates: TaskCandidate[]): void {
    for (const candidate of candidates) {
      if (candidate.sessionId !== sessionId) continue;
      if (this.offers.has(candidate.fingerprint)) continue;
      this.offers.set(candidate.fingerprint, {
        fingerprint: candidate.fingerprint,
        sessionId: candidate.sessionId,
        seqFirst: candidate.seqFirst,
        seqLastExclusive: candidate.seqLastExclusive,
        signal: candidate.signal,
        explicit: candidate.explicit,
        reportedOutcome: candidate.reportedOutcome,
        decision: 'pending',
        execution: 'none',
        surfaced: false,
      });
    }
  }

  /**
   * Evaluates whether a new offer may surface now. Returns the candidate when
   * this call newly offers it, otherwise null. At most one active (offered but
   * undecided) offer exists per engine: further candidates wait as pending.
   * Call only at exchange-close boundaries — never mid-turn.
   */
  evaluateOffer(sessionId: string): TaskCandidate | null {
    for (const record of this.offers.values()) {
      if (record.sessionId !== sessionId) continue;
      if (record.decision === 'offered') return null;
    }
    for (const record of this.offers.values()) {
      if (record.sessionId !== sessionId) continue;
      if (record.decision !== 'pending') continue;
      record.decision = 'offered';
      return {
        sessionId: record.sessionId,
        seqFirst: record.seqFirst,
        seqLastExclusive: record.seqLastExclusive,
        signal: record.signal,
        explicit: record.explicit,
        reportedOutcome: record.reportedOutcome,
        fingerprint: record.fingerprint,
        detail: '',
      };
    }
    return null;
  }

  /** Offered-but-unsurfaced records, oldest first; marks them surfaced. */
  drainUnsurfaced(sessionId: string): TaskCandidate[] {
    const out: TaskCandidate[] = [];
    for (const record of this.offers.values()) {
      if (record.sessionId !== sessionId) continue;
      if (record.decision !== 'offered' || record.surfaced) continue;
      record.surfaced = true;
      out.push({
        sessionId: record.sessionId,
        seqFirst: record.seqFirst,
        seqLastExclusive: record.seqLastExclusive,
        signal: record.signal,
        explicit: record.explicit,
        reportedOutcome: record.reportedOutcome,
        fingerprint: record.fingerprint,
        detail: '',
      });
    }
    return out;
  }

  /**
   * Applies one developer command to this session's candidates. Resolution
   * order: active offer first, then latest offered-undecided, then latest
   * pending, then latest deferred, then latest failed capture-request
   * (explicit retry). A later only/later/no may additionally revoke a
   * capture-requested choice whose execution never started; executing or done
   * runs can never be un-run. Never touches another session. `done` is
   * boundary-only and handled by the caller. `no` is an explicit decline
   * alias for the deferred path (suppress, allow explicit reconsideration);
   * the `via` field preserves which word was used.
   */
  decide(sessionId: string, verb: 'capture' | 'only' | 'later' | 'no'): CommandOutcome {
    const scoped = [...this.offers.values()].filter((record) => record.sessionId === sessionId);
    if (scoped.length === 0) return { acted: false, reason: 'no-pending-candidate' };
    const reversed = [...scoped].reverse();
    const active = scoped.find((record) => record.decision === 'offered');
    const awaiting = active ??
      reversed.find((record) => record.decision === 'pending') ??
      reversed.find((record) => record.decision === 'deferred') ??
      reversed.find((record) => record.decision === 'capture-requested' && record.execution === 'failed');
    if (awaiting !== undefined) {
      if (verb === 'capture') {
        // A completed run stays completed: re-invocation is meaningless.
        // A failed run may be retried explicitly (execution guard decides).
        if (awaiting.execution === 'done') return { acted: false, reason: 'no-pending-candidate' };
        awaiting.decision = 'capture-requested';
        if (awaiting.execution === 'failed') awaiting.execution = 'none';
        delete awaiting.lastError;
        return { acted: true, action: 'capture-requested', fingerprint: awaiting.fingerprint };
      }
      if (verb === 'only') {
        awaiting.decision = 'handled-only';
        return { acted: true, action: 'handled-only', fingerprint: awaiting.fingerprint };
      }
      awaiting.decision = 'deferred';
      return { acted: true, action: 'deferred', fingerprint: awaiting.fingerprint, via: verb };
    }
    // Revocation: only/later/no withdraw a capture request whose execution
    // never started. Executing or done runs are immutable past this point.
    if (verb !== 'capture') {
      const revocable = reversed.find((record) =>
        record.decision === 'capture-requested' && record.execution === 'none');
      if (revocable !== undefined) {
        revocable.decision = verb === 'only' ? 'handled-only' : 'deferred';
        delete revocable.decidedAssessment;
        if (verb === 'only') {
          return { acted: true, action: 'handled-only', fingerprint: revocable.fingerprint };
        }
        return { acted: true, action: 'deferred', fingerprint: revocable.fingerprint, via: verb };
      }
    }
    return { acted: false, reason: 'no-pending-candidate' };
  }

  /**
   * Binds a decision to the exact assessment version it was made against
   * (audit trail only; execution keeps using the frozen range). Returns false
   * for unknown fingerprints or assessment/session mismatches.
   */
  bindAssessment(
    fingerprint: string,
    assessment: { sessionId: string; fingerprint: string; version: number } | null,
  ): boolean {
    const record = this.offers.get(fingerprint);
    if (record === undefined || assessment === null) return false;
    if (assessment.sessionId !== record.sessionId) return false;
    record.decidedAssessment = { fingerprint: assessment.fingerprint, version: assessment.version };
    return true;
  }

  /** Metadata-only status for one session. Read-only; changes nothing. */
  status(sessionId: string): OfferStatusView[] {
    return [...this.offers.values()]
      .filter((record) => record.sessionId === sessionId)
      .map(toStatusView);
  }

  /**
   * Candidates whose choice is capture-requested and which have never started
   * (or failed and were explicitly re-requested). The caller resolves ranges
   * against finalized records and invokes understanding; this only lists.
   * Returns copies — mutating a listed row cannot alter engine state.
   */
  dueForExecution(sessionId: string): OfferRecord[] {
    return [...this.offers.values()]
      .filter((record) =>
        record.sessionId === sessionId &&
        record.decision === 'capture-requested' &&
        record.execution !== 'executing' &&
        record.execution !== 'done')
      .map((record) => ({ ...record }));
  }

  /**
   * Concurrency guard: returns false when this fingerprint is already
   * executing or done, preventing duplicate concurrent understanding runs.
   */
  beginExecution(fingerprint: string): boolean {
    const record = this.offers.get(fingerprint);
    if (record === undefined) return false;
    if (record.execution === 'executing' || record.execution === 'done') return false;
    record.execution = 'executing';
    return true;
  }

  /** Records an execution outcome. Retryability is decided by the caller. */
  finishExecution(fingerprint: string, ok: boolean, error?: string): void {
    const record = this.offers.get(fingerprint);
    if (record === undefined) return;
    if (ok) {
      record.execution = 'done';
      delete record.lastError;
    } else {
      record.execution = 'failed';
      if (error !== undefined) record.lastError = error.slice(0, 200);
    }
  }

  /**
   * Drops a candidate whose range proved unresolvable. Terminal: stale records
   * are never re-offered and no later command can revive them (decide() only
   * resolves pending/offered/deferred). Honest, not silent — visible in status.
   */
  markStale(fingerprint: string, reason: string): void {
    const record = this.offers.get(fingerprint);
    if (record === undefined) return;
    record.decision = 'stale';
    record.execution = 'none';
    record.lastError = `stale: ${reason.slice(0, 200)}`;
  }

/** Lookup for execution bookkeeping. Returns a copy; never the live row. */
  get(fingerprint: string): OfferRecord | undefined {
    const record = this.offers.get(fingerprint);
    return record === undefined ? undefined : { ...record };
  }
}

/**
 * Validates a candidate range against an authoritative finalized record
 * count. Pure and offline-testable; the finalize path must call this instead
 * of trusting local counts. Never widens, truncates, or invents records.
 */
export function resolveTaskRange(
  recordCount: number,
  seqFirst: number,
  seqLastExclusive: number,
): { ok: true } | { ok: false; reason: string } {
  if (!Number.isInteger(recordCount) || recordCount < 0) {
    return { ok: false, reason: 'finalized record count unavailable' };
  }
  if (!Number.isInteger(seqFirst) || !Number.isInteger(seqLastExclusive) ||
      seqFirst < 0 || seqFirst >= seqLastExclusive) {
    return { ok: false, reason: 'malformed range' };
  }
  if (seqLastExclusive > recordCount) {
    return { ok: false, reason: `range [${seqFirst}, ${seqLastExclusive}) exceeds finalized ${recordCount} records` };
  }
  return { ok: true };
}
