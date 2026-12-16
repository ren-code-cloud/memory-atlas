/**
 * PHASE 16 STAGE 3H — conversational memory-approval intake (pure state).
 *
 * A pure module: no OpenCode SDK objects, no network, no database, no
 * filesystem, no LLM calls, no randomness, no clock. It tracks pending human
 * approvals for advisory memory proposals inside one process lifetime, keyed
 * by the offering task's candidate fingerprint.
 *
 * Normative rule (Stage 3H decision): the ONLY utterance that can authorize a
 * governed-memory write is an explicit `/atlas approve <prefix>` command,
 * where `<prefix>` uniquely identifies the pending proposal's fingerprint.
 * Natural-language approval ("yes", "looks good", "ship it") NEVER authorizes
 * a write — such messages are ordinary prompts and flow through the existing
 * task machinery untouched.
 *
 * Companion commands: `/atlas reject <prefix>` records a `rejected` decision,
 * `/atlas defer <prefix>` records a `deferred` decision. Neither creates
 * canonical Memory. All three verbs share one strict whole-message grammar
 * (same discipline as the `/atlas` capture commands): quoted, explanatory,
 * or multi-sentence mentions can never match.
 *
 * Association model (all in-memory):
 *  - At most ONE pending approval exists per Atlas session (mirrors the
 *    single-active-offer invariant). A second proposal is refused until the
 *    first resolves — ambiguity can never silently pick a task.
 *  - Each pending approval binds the exact assessment fingerprint + version
 *    it was proposed against. A decide-time mismatch (follow-up work split
 *    the assessment, or the span moved on) marks the approval STALE and
 *    refuses the write. Stale is terminal: no later command revives it.
 *  - Terminal states (approved / rejected / deferred / stale) make repeats
 *    safe no-ops (`already-decided`).
 *
 * This engine never performs writes itself. It returns an
 * `approval-requested` effect; the caller POSTs to the existing human-governed
 * decision endpoint and reports back via `finishApproval`. Transport failures
 * keep the approval pending so the human can retry explicitly.
 *
 * Process restart discards all state by design (documented limitation, same
 * as the offer engine). Durable idempotency for approvals rests on the
 * server: the decisions endpoint returns the existing row on equivalent
 * retry and conflicts on divergent re-approval.
 */
export type ApprovalVerb = 'approve' | 'reject' | 'defer';

export interface ParsedApprovalCommand {
  verb: ApprovalVerb;
  /** Lowercased hex prefix as typed (uniqueness is checked against pending). */
  prefix: string;
}

/**
 * Strict whole-message approval grammar. The ENTIRE trimmed message must be
 * `/atlas <verb> <hex-prefix>` with nothing before it; trailing text after
 * the prefix is accepted and ignored (never stored — approval arguments are
 * intentionally unsupported so user content cannot enter approval state).
 * The prefix must be 4–64 hex characters: long enough to resist accidents,
 * bounded by the sha256 fingerprint length. Case-insensitive.
 */
const APPROVAL_PATTERN = /^\/atlas\s+(approve|reject|defer)\s+([0-9a-f]{4,64})(?:\s|$)/i;

/**
 * Shape-level recognition for control treatment: any message that OPENS with
 * an approval verb — even with a missing or malformed prefix — carries no
 * task evidence. The assessment layer must ignore such exchanges so a typo'd
 * approval can never extend, split, or invalidate the pending task by side
 * effect. Recognition is recognition only; only `parseApprovalCommand`
 * authorizes action.
 */
const APPROVAL_LIKE_PATTERN = /^\/atlas\s+(approve|reject|defer)(?:\s|$)/i;

export function parseApprovalCommand(text: string): ParsedApprovalCommand | null {
  if (typeof text !== 'string') return null;
  const match = APPROVAL_PATTERN.exec(text.trim());
  if (match === null) return null;
  const verb = match[1].toLowerCase() as ApprovalVerb;
  return { verb, prefix: match[2].toLowerCase() };
}

/** True for any approval-verb-led message, including malformed attempts. */
export function isApprovalLike(text: string): boolean {
  if (typeof text !== 'string') return false;
  return APPROVAL_LIKE_PATTERN.test(text.trim());
}

/** Exact natural replies accepted only when the previous assistant turn asked the proposal question. */
export function isNaturalApprovalReply(text: string): boolean {
  return isNaturalApprovalAffirmativeReply(text) || isNaturalApprovalNegativeReply(text);
}

export function isNaturalApprovalAffirmativeReply(text: string): boolean {
  if (typeof text !== 'string') return false;
  const normalized = text.trim().toLowerCase().replace(/[.!?]+$/, '').trim();
  return /^(yes|yes save it|save it|keep it|keep this memory|approve|go ahead)$/.test(normalized);
}

function isNaturalApprovalNegativeReply(text: string): boolean {
  if (typeof text !== 'string') return false;
  const normalized = text.trim().toLowerCase().replace(/[.!?]+$/, '').trim();
  return /^(no|no thanks|do not save it|don't save it|skip it|not now)$/.test(normalized);
}

/** Human-visible decision state for one proposal. */
export type ApprovalDecision =
  | 'pending'
  | 'approved'
  | 'rejected'
  | 'deferred'
  | 'stale';

export interface ApprovalRecord {
  /** Offering task's candidate fingerprint; also the governance candidateId. */
  fingerprint: string;
  sessionId: string;
  seqFirst: number;
  seqLastExclusive: number;
  decision: ApprovalDecision;
  /** True only after the exact proposal question was observed in assistant output. */
  promptPresented: boolean;
  /**
   * Assessment this approval was proposed against (fingerprint + version at
   * propose time). The decide-time liveness check compares against the live
   * assessment for the same task start; any drift refuses the write.
   */
  boundAssessment: { fingerprint: string; version: number };
  /** Restored from the authoritative proposal ledger after an OpenCode restart. */
  recovered?: boolean;
  /** Set when a governed-write attempt failed transport-side; cleared on decide. */
  lastError?: string;
}

/** Live assessment snapshot supplied by the caller at decide/finish time. */
export interface AssessmentSnapshot {
  fingerprint: string;
  version: number;
}

/** Compact, metadata-only view. Never proposal content. */
export interface ApprovalStatusView {
  fingerprint: string;
  range: string;
  seqFirst: number;
  seqLastExclusive: number;
  decision: ApprovalDecision;
  boundAssessment: { fingerprint: string; version: number };
  lastError?: string;
}

export type ApprovalOutcome =
  | { acted: false; reason: 'not-a-command' | 'no-pending-approval' | 'unknown-prefix' | 'already-decided' | 'stale' }
  | { acted: true; action: 'approval-requested'; verb: ApprovalVerb; fingerprint: string };

export type FinishApprovalResult = 'decided' | 'kept-pending' | 'stale';

function validSession(sessionId: string): boolean {
  return typeof sessionId === 'string' && sessionId.length > 0;
}

function validRange(seqFirst: number, seqLastExclusive: number): boolean {
  return Number.isInteger(seqFirst) &&
    Number.isInteger(seqLastExclusive) &&
    seqFirst >= 0 &&
    seqFirst < seqLastExclusive;
}

function validFingerprint(fingerprint: string): boolean {
  return typeof fingerprint === 'string' && /^[0-9a-f]{64}$/i.test(fingerprint);
}

function validSnapshot(snapshot: AssessmentSnapshot | null | undefined): snapshot is AssessmentSnapshot {
  return typeof snapshot === 'object' && snapshot !== null &&
    typeof snapshot.fingerprint === 'string' && snapshot.fingerprint.length > 0 &&
    Number.isInteger(snapshot.version) && snapshot.version >= 1;
}

function toStatusView(record: ApprovalRecord): ApprovalStatusView {
  return {
    fingerprint: record.fingerprint.slice(0, 12),
    range: `[${record.seqFirst}, ${record.seqLastExclusive})`,
    seqFirst: record.seqFirst,
    seqLastExclusive: record.seqLastExclusive,
    decision: record.decision,
    boundAssessment: {
      fingerprint: record.boundAssessment.fingerprint.slice(0, 12),
      version: record.boundAssessment.version,
    },
    ...(record.lastError === undefined ? {} : { lastError: record.lastError }),
  };
}

function terminalFor(verb: ApprovalVerb): ApprovalDecision {
  return verb === 'approve' ? 'approved' : verb === 'reject' ? 'rejected' : 'deferred';
}

/**
 * Transient per-session approval engine. All methods are total and
 * synchronous; the engine never touches capture buffers, storage, or network.
 * Fingerprints are session-scoped by the caller: always pass the owning
 * Atlas session id, so an approval from another session can never act here.
 */
export class TaskApprovalEngine {
  private readonly approvals = new Map<string, ApprovalRecord>();

  /**
   * Registers one advisory proposal as pending approval. Returns false
   * (refusing the proposal, changing nothing) when the inputs are malformed,
   * the fingerprint is already known, or another approval is still pending
   * for this session — ambiguity must never queue silently.
   */
  noteProposal(
    sessionId: string,
    proposal: {
      fingerprint: string;
      seqFirst: number;
      seqLastExclusive: number;
      boundAssessment: AssessmentSnapshot;
    },
  ): boolean {
    if (!validSession(sessionId)) return false;
    if (!validFingerprint(proposal.fingerprint)) return false;
    if (!validRange(proposal.seqFirst, proposal.seqLastExclusive)) return false;
    if (!validSnapshot(proposal.boundAssessment)) return false;
    if (this.approvals.has(proposal.fingerprint)) return false;
    for (const record of this.approvals.values()) {
      if (record.sessionId === sessionId && record.decision === 'pending') return false;
    }
    this.approvals.set(proposal.fingerprint, {
      fingerprint: proposal.fingerprint,
      sessionId,
      seqFirst: proposal.seqFirst,
      seqLastExclusive: proposal.seqLastExclusive,
      decision: 'pending',
      promptPresented: false,
      boundAssessment: {
        fingerprint: proposal.boundAssessment.fingerprint,
        version: proposal.boundAssessment.version,
      },
    });
    return true;
  }

  /** Restores an exact persisted proposal; it still requires a new question presentation. */
  restoreProposal(
    sessionId: string,
    proposal: {
      fingerprint: string;
      seqFirst: number;
      seqLastExclusive: number;
      boundAssessment: AssessmentSnapshot;
    },
  ): boolean {
    if (!validSession(sessionId) || !validFingerprint(proposal.fingerprint) ||
        !validRange(proposal.seqFirst, proposal.seqLastExclusive) || !validSnapshot(proposal.boundAssessment) ||
        this.approvals.has(proposal.fingerprint)) return false;
    for (const record of this.approvals.values()) {
      if (record.sessionId === sessionId && record.decision === 'pending') return false;
    }
    this.approvals.set(proposal.fingerprint, {
      fingerprint: proposal.fingerprint,
      sessionId,
      seqFirst: proposal.seqFirst,
      seqLastExclusive: proposal.seqLastExclusive,
      decision: 'pending',
      promptPresented: false,
      recovered: true,
      boundAssessment: { ...proposal.boundAssessment },
    });
    return true;
  }

  /** Mark the pending proposal as presented only after its question appeared in assistant text. */
  markPromptPresented(sessionId: string, fingerprint: string): boolean {
    const record = this.approvals.get(fingerprint);
    if (!record || record.sessionId !== sessionId || record.decision !== 'pending') return false;
    record.promptPresented = true;
    return true;
  }

  /** Consume the displayed-question binding without changing proposal state. */
  clearPromptPresented(sessionId: string, fingerprint: string): boolean {
    const record = this.approvals.get(fingerprint);
    if (!record || record.sessionId !== sessionId || record.decision !== 'pending') return false;
    record.promptPresented = false;
    return true;
  }

  /** Natural-language replies never authorize a decision; consume the presented binding only. */
  decideNaturalReply(
    sessionId: string,
    _text: string,
    _liveAssessment: AssessmentSnapshot | null,
  ): ApprovalOutcome {
    const pending = this.pendingFor(sessionId);
    if (pending === null || !pending.promptPresented) return { acted: false, reason: 'not-a-command' };
    // The question was the immediately preceding assistant turn; consume that
    // binding so a later "yes" cannot act on it. Natural replies are ordinary
    // prompts and never produce a decision here.
    const record = this.approvals.get(pending.fingerprint);
    if (record) record.promptPresented = false;
    return { acted: false, reason: 'not-a-command' };
  }

  /** The session's pending approval, if any. Returns a copy. */
  pendingFor(sessionId: string): ApprovalRecord | null {
    for (const record of this.approvals.values()) {
      if (record.sessionId === sessionId && record.decision === 'pending') {
        return { ...record, boundAssessment: { ...record.boundAssessment } };
      }
    }
    return null;
  }

  /**
   * Applies one parsed approval command. The prefix must match the pending
   * approval's fingerprint; the live assessment snapshot for the same task
   * must still equal the bound snapshot. Any drift marks the approval stale
   * (terminal) and refuses the write — approval after a task has changed is
   * never allowed. State changes only on stale-marking; a successful match
   * returns an `approval-requested` effect WITHOUT deciding, so the caller
   * can perform the governed write first and report back via finishApproval.
   *
   * Deliberate scope rule: later CONTINUATIONS (reopened spans past the
   * bound range) do NOT stale the approval. The proposal→request→approval
   * cycle necessarily spans at least one exchange (the model's request
   * turn), so any continuation-based rule would refuse every real approval.
   * Split semantics keep the bound range frozen and immutable, and the
   * explicit prefix binds exactly that range — the write can never leak onto
   * newer work. Same-span re-assessment (version/fingerprint drift) DOES
   * stale, and the caller flags newer spans in the decision note and logs.
   */
  decide(
    sessionId: string,
    verb: ApprovalVerb,
    prefix: string,
    live: AssessmentSnapshot | null,
  ): ApprovalOutcome {
    if (!validSession(sessionId)) return { acted: false, reason: 'no-pending-approval' };
    const pending = this.pendingFor(sessionId);
    if (pending === null) {
      // A terminal record for this session means the human already decided:
      // repeats are safe no-ops, never resurrections.
      for (const record of this.approvals.values()) {
        if (record.sessionId === sessionId) return { acted: false, reason: 'already-decided' };
      }
      return { acted: false, reason: 'no-pending-approval' };
    }
    if (typeof prefix !== 'string' || !pending.fingerprint.toLowerCase().startsWith(prefix.toLowerCase())) {
      return { acted: false, reason: 'unknown-prefix' };
    }
    const liveRecord = this.approvals.get(pending.fingerprint);
    if (liveRecord === undefined || liveRecord.decision !== 'pending') {
      return { acted: false, reason: 'already-decided' };
    }
    if (!liveRecord.recovered && (!validSnapshot(live) ||
        live.fingerprint !== liveRecord.boundAssessment.fingerprint ||
        live.version !== liveRecord.boundAssessment.version)) {
      liveRecord.decision = 'stale';
      liveRecord.lastError = 'stale: task assessment moved since proposal; re-review in Archive';
      return { acted: false, reason: 'stale' };
    }
    delete liveRecord.lastError;
    return { acted: true, action: 'approval-requested', verb, fingerprint: liveRecord.fingerprint };
  }

  /**
   * Reports the governed-write outcome for a previously requested approval.
   * `live` is re-checked: the write must still describe the current task.
   *  - write failed → stays pending (explicit retry allowed), error recorded.
   *  - write ok but task moved mid-write → stale (audit flag; the frozen
   *    range the write referenced never changes, but the task moved on).
   *  - write ok and task current → terminal decided state for the verb.
   * Returns false for unknown fingerprints.
   */
  finishApproval(
    fingerprint: string,
    verb: ApprovalVerb,
    ok: boolean,
    live: AssessmentSnapshot | null,
    error?: string,
  ): FinishApprovalResult | null {
    const record = this.approvals.get(fingerprint);
    if (record === undefined) return null;
    if (record.decision !== 'pending') return 'decided';
    if (!ok) {
      if (error !== undefined) record.lastError = error.slice(0, 200);
      return 'kept-pending';
    }
    if (!record.recovered && (!validSnapshot(live) ||
        live.fingerprint !== record.boundAssessment.fingerprint ||
        live.version !== record.boundAssessment.version)) {
      record.decision = 'stale';
      record.lastError = 'stale: task assessment moved during the governed write';
      return 'stale';
    }
    record.decision = terminalFor(verb);
    delete record.lastError;
    return 'decided';
  }

  /**
   * Drops a PENDING approval whose task proved unresolvable. Terminal:
   * stale records are never re-approved and no later command can revive
   * them. Decided records (approved/rejected/deferred/stale) are immutable
   * and never regress — terminal stays terminal.
   */
  markStale(fingerprint: string, reason: string): void {
    const record = this.approvals.get(fingerprint);
    if (record === undefined || record.decision !== 'pending') return;
    record.decision = 'stale';
    record.lastError = `stale: ${reason.slice(0, 200)}`;
  }

  /** Lookup for write bookkeeping. Returns a copy; never the live row. */
  get(fingerprint: string): ApprovalRecord | undefined {
    const record = this.approvals.get(fingerprint);
    return record === undefined
      ? undefined
      : { ...record, boundAssessment: { ...record.boundAssessment } };
  }

  /** Metadata-only status for one session. Read-only; changes nothing. */
  status(sessionId: string): ApprovalStatusView[] {
    return [...this.approvals.values()]
      .filter((record) => record.sessionId === sessionId)
      .map(toStatusView);
  }
}
