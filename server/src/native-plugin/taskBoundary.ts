/**
 * PHASE 16 STAGE 1 — deterministic task-boundary detection.
 *
 * A pure module: no OpenCode SDK objects, no network, no database, no
 * filesystem, no LLM calls, no randomness, no clock. It observes typed
 * exchange events (already seen by the plugin lifecycle) and proposes
 * CANDIDATE task boundaries — never a claim that work is complete or
 * successful.
 *
 * Core model: a task is a record range [seqFirst, seqLastExclusive) inside the
 * ORIGINAL Atlas session. Turn indices and future record sequences share one
 * space — capture appends turns in order and assigns `sequence` by position at
 * finalize — so a range observed now stays valid when records materialize.
 * Nothing here creates sessions, splits history, or writes anything.
 *
 * Signal discipline:
 *  - explicit-marker: the developer typed `/atlas done`. Strongest signal.
 *  - completion-cue / unresolved-cue: assistant language matched a documented
 *    cue in a non-negated sentence. A cue is language evidence, not proof; a
 *    candidate NEVER asserts success.
 *  - Anything ambiguous (failed exchanges, progress updates, plain follow-ups)
 *    extends the current task silently. No boundary is guessed.
 *
 * Deduplication is deterministic and in-memory: a fingerprint over
 * (version, sessionId, range, signal) is recorded on emission, so replayed or
 * repeated inputs cannot re-emit. Durable idempotency belongs to a later stage.
 */
import { createHash } from 'node:crypto';

/** Version tag baked into every fingerprint; bump when cue semantics change. */
export const TASK_BOUNDARY_VERSION = 'task-boundary-v1';

/**
 * Explicit developer marker. The FIRST token must be `/atlas` and the second
 * `done` (case-insensitive); trailing text is accepted but never stored.
 * Anything else starting with `/atlas` is ignored — unknown subcommands must
 * not trigger boundaries.
 */
export const TASK_MARKER_PATTERN = /^\/atlas\s+done(?:\s|$)/i;

/** Where a candidate came from. Explicit markers outrank inferred cues. */
export type BoundarySignal = 'explicit-marker' | 'completion-cue' | 'unresolved-cue' | 'explicit-memory-request';

/**
 * What the OBSERVED LANGUAGE suggests — never a verdict on the work.
 * `completed-like` means the assistant used completion language; it does NOT
 * mean tests really passed or the task succeeded. `unknown` is honest for
 * explicit markers: the developer closed the task, the module knows nothing
 * about its outcome.
 */
export type ReportedOutcome = 'completed-like' | 'unresolved-like' | 'unknown';

export interface TaskCandidate {
  /** Atlas session id whose record space the range belongs to. */
  sessionId: string;
  /** First record index (inclusive) of the task. */
  seqFirst: number;
  /** One-past-last record index (exclusive) of the task. */
  seqLastExclusive: number;
  signal: BoundarySignal;
  /** True only for developer-typed `/atlas done`. */
  explicit: boolean;
  reportedOutcome: ReportedOutcome;
  /** Stable idempotency key: sha256 over version, session, range, signal. */
  fingerprint: string;
  /** Compact signal label for operators; never conversation content. */
  detail: string;
}

/** A closed exchange as observed by the plugin lifecycle. */
export interface ExchangeClosedInput {
  sessionId: string;
  /** Turn index where this exchange's records begin. */
  seqFirst: number;
  /** Turn index one past this exchange's last record. */
  seqLastExclusive: number;
  /** Joined assistant text of the closed exchange (may be empty). */
  assistantText: string;
  /** True when the exchange closed via an error path. */
  failed: boolean;
}

/** A user prompt arrival as observed by the plugin lifecycle. */
export interface PromptArrivedInput {
  sessionId: string;
  /** Turn index where the arriving prompt's records will begin. */
  seqStart: number;
  /** Raw prompt text (used ONLY for marker recognition, never stored). */
  text: string;
}

interface SessionBoundaryState {
  /** Start of the currently open task (inclusive record index). */
  taskStart: number;
  /** Emitted candidates by fingerprint (insertion order). */
  emitted: Map<string, TaskCandidate>;
}

interface CueMatch {
  cueId: string;
  outcome: Extract<ReportedOutcome, 'completed-like' | 'unresolved-like'>;
}

/**
 * Documented completion cues. Each entry is deliberately narrow: a cue fires
 * only inside a single sentence with no negation token (see NEGATION_PATTERN).
 * These are SIGNALS, not proof — see ReportedOutcome.
 */
const COMPLETED_CUES: ReadonlyArray<readonly [string, RegExp]> = [
  ['implementation-complete', /\b(implement(?:ation|ed)?|fix(?:ed|es)?|feature|change|refactor(?:ed|ing)?|patch|migration)\b.{0,40}\bcomplet(?:e|ed|ion)\b/i],
  ['audit-complete', /\b(audit|review|investigation|analysis|assessment)\b.{0,40}\bcomplet(?:e|ed|ion)\b/i],
  ['tests-passed', /(?:\btests?\b.{0,30}\bpass(?:ed|ing)?\b|\bpass(?:es|ed|ing)?\b.{0,20}\btests?\b|\bpassing\b.{0,20}\btests?\b|\bbuild\b.{0,20}\bgreen\b|\bsuite\b.{0,20}\bgreen\b)/i],
  ['issue-resolved', /\b(issue|problem|bug|error|failure)\b.{0,40}\b(resolved|fixed|finished|closed)\b/i],
  ['root-cause-found', /\broot\s+cause\b.{0,30}\b(found|identified|confirmed)\b/i],
  ['work-done', /\b(?:work|task|job)\b.{0,20}\b(?:is\s+|was\s+)?(?:done|finished|complete)\b/i],
];

/**
 * Language suggesting the work did NOT conclude. When both a completed-like
 * and an unresolved-like cue appear, the unresolved reading wins: the module
 * must never misreport a struggling task as successful.
 */
const UNRESOLVED_CUES: ReadonlyArray<readonly [string, RegExp]> = [
  ['remains-unresolved', /\bremains?\s+unresolved\b/i],
  ['still-failing', /\bstill\s+(?:failing|fail(?:ed|s)?|broken|unresolved|blocked)\b/i],
  ['tests-failed', /\btests?\b.{0,20}\bfailed\b/i],
  ['build-failed', /\bbuild\b.{0,20}\b(?:failed|broken)\b/i],
  ['could-not-complete', /\b(?:could(?:n'?t|\s+not)|unable\s+to|failed\s+to)\b.{0,40}\b(?:complet|fix|resolv|reproduc|verif)/i],
  ['blocked', /\bblocked\b.{0,30}\b(?:by|on|until)\b/i],
  ['no-conclusion', /\b(?:no\s+conclusion|inconclusive|need\s+more\s+(?:info|data|time)|open\s+questions?)\b/i],
];

/**
 * Present-tense failure evidence (Stage 1.1). A match in a NON-VETOED,
 * non-interrogative sentence emits unresolved-like on its own ("The deployment
 * failed."). A match in a vetoed sentence ("...is not working") cannot initiate
 * a claim — preserving the veto for standalone failure statements — but still
 * DEMOTES an otherwise-completed outcome from elsewhere in the exchange (see
 * classifyCompletion). Rationale is conservative in both directions: vetoed
 * text never starts a claim, yet it can contradict a completion claim.
 * Interrogatives never count.
 */
const FAILURE_EVIDENCE: ReadonlyArray<readonly [string, RegExp]> = [
  ['tests-failing', /\btests?\b.{0,20}\bfaile?[ds]?\b/i],
  ['not-working', /\bnot\s+working\b/i],
  ['does-not-work', /\bdoesn'?t\s+work\b/i],
  ['action-failed', /\b(?:failed|failing|fails|broke|broken)\b/i],
];

/**
 * Instruction-prose guard (Stage 1.1). A sentence STARTING with one of these
 * verbs is documentation or an instruction ("Mark the task done in the
 * docs."), not a completion report — so the work-done cue is skipped there.
 * Terse reports ("Task done.", "The task is done.") do not start this way and
 * still match. Other cues are unaffected.
 */
const INSTRUCTION_START_PATTERN =
  /^(?:please\s+)?(?:mark|write|document|explain|describe|note|list|ensure|make\s+sure|update)\b/i;

/**
 * Sentence-level veto for COMPLETION/UNRESOLVED cues. A cue inside a sentence
 * carrying one of these tokens is about intent, plans, questions, or negation
 * — not completion. Bare "no" is deliberately ABSENT: "tests passed with no
 * failures" is a true positive. "still" is likewise absent: it belongs to the
 * still-failing cue, and "still <verb>ing" without a cue (e.g. "still working
 * on it") matches nothing anyway. FAILURE_EVIDENCE is intentionally NOT
 * subject to this veto (see above).
 */
const NEGATION_PATTERN = /\b(not|n'?t|never|without|yet|pending|in\s+progress|upcoming|will\b|plan(?:ning|s)?\s+to|let'?s|todo|going\s+to|need\s+to|have\s+to|should|must)\b/i;

/**
 * Interrogative veto: a question ("Did the tests fail?") must never read as a
 * completion claim, even when it contains cue words.
 */
const INTERROGATIVE_PATTERN = /^(?:did|does|do|is|are|was|were|have|has|can|could|will|would|should|what|when|where|which|who|how|why)\b/i;

function splitSentences(text: string): string[] {
  // The terminator is kept so trailing "?" stays detectable for the veto.
  const parts = text.split(/[\n]+/).flatMap((line) => line.match(/[^.!?]+[!?.]*/g) ?? []);
  return parts
    .map((sentence) => sentence.trim().replace(/\s+/g, ' '))
    .filter((sentence) => sentence.length > 0);
}

function isInterrogative(sentence: string): boolean {
  if (/\?\s*$/.test(sentence)) return true;
  return INTERROGATIVE_PATTERN.test(sentence);
}

/**
 * Classifies closed-exchange assistant text. Returns the matched cue, or null
 * when nothing completion-shaped was said. Failed exchanges are never
 * classified by the caller.
 *
 * Ordering rule (Stage 1.1): positions decide. A completed cue counts as
 * RESOLVED only when the LAST failure evidence sits strictly BEFORE the LAST
 * completed cue (narrative order = temporal order heuristic). Failure evidence
 * in a later sentence ("Tests passed, but the fix is not working.") — or at a
 * later offset in the same sentence ("...complete, but tests fail.") —
 * demotes the outcome to unresolved-like. Standalone failure evidence in a
 * clean (non-vetoed) sentence ("The deployment failed.") emits unresolved-like
 * on its own; in a vetoed sentence it only demotes, never initiates — so "The
 * fix is not working." alone stays silent while still contradicting a
 * completion claim elsewhere. A vetoed sentence can still carry a completed
 * cue for demotion purposes ("Tests passed, but the fix is not working." is
 * one vetoed sentence): veto suppresses initiation, not contradiction. An
 * unresolved cue always wins outright, as before.
 */
export function classifyCompletion(assistantText: string): CueMatch | null {
  interface Mark { cueId: string; sentence: number; offset: number }
  let completed: Mark | null = null;
  let completedVetoed: Mark | null = null;
  let unresolved: string | null = null;
  let lastFailureAny: Mark | null = null;
  let lastFailureClean: Mark | null = null;
  const sentences = splitSentences(assistantText);
  for (let index = 0; index < sentences.length; index += 1) {
    const sentence = sentences[index];
    // Interrogatives are never evidence of anything (completion or failure).
    if (isInterrogative(sentence)) continue;
    const vetoed = NEGATION_PATTERN.test(sentence);
    if (!vetoed) {
      for (const [cueId, pattern] of COMPLETED_CUES) {
        // Instruction prose ("Mark the task done in the docs.") is not a
        // completion report, even though it names task + done.
        if (cueId === 'work-done' && INSTRUCTION_START_PATTERN.test(sentence)) continue;
        const match = pattern.exec(sentence);
        if (match !== null) {
          completed = { cueId, sentence: index, offset: match.index };
          break;
        }
      }
      if (unresolved === null) {
        const hit = UNRESOLVED_CUES.find(([, pattern]) => pattern.test(sentence));
        if (hit !== undefined) unresolved = hit[0];
      }
    } else {
      // A vetoed sentence cannot initiate a claim, but a completion phrase in
      // it can still be contradicted by failure evidence in the same exchange.
      for (const [cueId, pattern] of COMPLETED_CUES) {
        if (cueId === 'work-done' && INSTRUCTION_START_PATTERN.test(sentence)) continue;
        const match = pattern.exec(sentence);
        if (match !== null) {
          completedVetoed = { cueId, sentence: index, offset: match.index };
          break;
        }
      }
    }
    // Failure evidence ignores the negation veto (failure statements contain
    // "not"); clean (non-vetoed) matches can also initiate (see below).
    const failure = FAILURE_EVIDENCE.find(([, pattern]) => pattern.test(sentence));
    if (failure !== undefined) {
      const at = sentence.search(failure[1]);
      lastFailureAny = { cueId: failure[0], sentence: index, offset: at };
      if (!vetoed) lastFailureClean = { cueId: failure[0], sentence: index, offset: at };
    }
  }
  const afterOrEqual = (later: Mark, earlier: Mark): boolean =>
    later.sentence > earlier.sentence ||
    (later.sentence === earlier.sentence && later.offset >= earlier.offset);
  // Conservative tie-break: never misreport a struggling task as successful.
  if (unresolved !== null) return { cueId: unresolved, outcome: 'unresolved-like' };
  if (completed !== null) {
    if (lastFailureAny !== null && afterOrEqual(lastFailureAny, completed)) {
      return { cueId: `failure-overrides-${completed.cueId}`, outcome: 'unresolved-like' };
    }
    return { cueId: completed.cueId, outcome: 'completed-like' };
  }
  if (completedVetoed !== null && lastFailureAny !== null && afterOrEqual(lastFailureAny, completedVetoed)) {
    return { cueId: `failure-overrides-${completedVetoed.cueId}`, outcome: 'unresolved-like' };
  }
  if (lastFailureClean !== null) {
    return { cueId: lastFailureClean.cueId, outcome: 'unresolved-like' };
  }
  return null;
}

/** True when the prompt is an explicit developer task-completion marker. */
export function isTaskMarker(text: string): boolean {
  return TASK_MARKER_PATTERN.test(text.trim());
}

/** Stable idempotency key for identical candidate inputs. */
export function candidateFingerprint(
  sessionId: string,
  seqFirst: number,
  seqLastExclusive: number,
  signal: BoundarySignal,
): string {
  return createHash('sha256')
    .update(`${TASK_BOUNDARY_VERSION}\n${sessionId}\n${seqFirst}\n${seqLastExclusive}\n${signal}`, 'utf8')
    .digest('hex');
}

function validRange(seqFirst: number, seqLastExclusive: number): boolean {
  return Number.isInteger(seqFirst) &&
    Number.isInteger(seqLastExclusive) &&
    seqFirst >= 0 &&
    seqFirst < seqLastExclusive;
}

function validSession(sessionId: string): boolean {
  return typeof sessionId === 'string' && sessionId.length > 0;
}

function buildCandidate(
  sessionId: string,
  seqFirst: number,
  seqLastExclusive: number,
  signal: BoundarySignal,
  explicit: boolean,
  reportedOutcome: ReportedOutcome,
  detail: string,
): TaskCandidate {
  return {
    sessionId,
    seqFirst,
    seqLastExclusive,
    signal,
    explicit,
    reportedOutcome,
    fingerprint: candidateFingerprint(sessionId, seqFirst, seqLastExclusive, signal),
    detail,
  };
}

/**
 * In-memory task-boundary detector. One instance may serve many sessions;
 * per-session task cursors and emission sets keep sessions isolated, so equal
 * sequence numbers in different sessions can never collide.
 *
 * Every method is total: malformed, stale, replayed, or ambiguous inputs yield
 * `[]`, never an exception, so detector use can never break the capture path.
 */
export class TaskBoundaryDetector {
  private readonly sessions = new Map<string, SessionBoundaryState>();

  private state(sessionId: string): SessionBoundaryState {
    let state = this.sessions.get(sessionId);
    if (state === undefined) {
      state = { taskStart: 0, emitted: new Map<string, TaskCandidate>() };
      this.sessions.set(sessionId, state);
    }
    return state;
  }

  private emit(state: SessionBoundaryState, candidate: TaskCandidate): TaskCandidate[] {
    if (state.emitted.has(candidate.fingerprint)) return [];
    state.emitted.set(candidate.fingerprint, candidate);
    state.taskStart = candidate.seqLastExclusive;
    return [candidate];
  }

  /**
   * Feeds one closed exchange. Emits at most one candidate: the task running
   * from the session cursor through this exchange, when its assistant text
   * carries a non-negated completion or unresolved cue. Failed exchanges,
   * cue-free exchanges, empty ranges, and stale replays extend the open task
   * silently.
   */
  observeExchangeClosed(input: ExchangeClosedInput): TaskCandidate[] {
    if (!validSession(input.sessionId)) return [];
    if (!validRange(input.seqFirst, input.seqLastExclusive)) return [];
    if (typeof input.assistantText !== 'string' || input.failed) return [];
    const state = this.state(input.sessionId);
    // Stale or overlapping replay: the cursor has moved past this range.
    if (input.seqFirst < state.taskStart) return [];
    const match = classifyCompletion(input.assistantText);
    if (match === null) return [];
    const signal: BoundarySignal = match.outcome === 'completed-like' ? 'completion-cue' : 'unresolved-cue';
    return this.emit(state, buildCandidate(
      input.sessionId,
      state.taskStart,
      input.seqLastExclusive,
      signal,
      false,
      match.outcome,
      `assistant cue ${match.cueId} (language only; success not asserted)`,
    ));
  }

  /**
   * Feeds one arriving user prompt. Only an explicit `/atlas done` marker can
   * emit here: it closes the running task over [taskStart, seqStart) and opens
   * the next task at seqStart. Ordinary prompts, follow-ups, and corrections
   * continue the open task with no boundary.
   *
   * The marker text itself is never stored; recognition is recognition only.
   * The marker exchange stays in raw capture under the NEW task — future
   * stages must treat a leading marker-only exchange as control, not content.
   */
  observeUserPrompt(input: PromptArrivedInput): TaskCandidate[] {
    if (!validSession(input.sessionId)) return [];
    if (!Number.isInteger(input.seqStart) || input.seqStart < 0) return [];
    if (typeof input.text !== 'string' || !isTaskMarker(input.text)) return [];
    const state = this.state(input.sessionId);
    if (input.seqStart < state.taskStart) return [];
    // Marker with no preceding task evidence: nothing to close, cursor stays.
    if (input.seqStart === state.taskStart) return [];
    return this.emit(state, buildCandidate(
      input.sessionId,
      state.taskStart,
      input.seqStart,
      'explicit-marker',
      true,
      'unknown',
      'developer marker /atlas done (boundary only; outcome unknown)',
    ));
  }

  /** Diagnostic cursor for tests and future stages; not an emission. */
  taskStartFor(sessionId: string): number {
    return this.state(sessionId).taskStart;
  }

  /**
   * Candidates emitted so far for one session, oldest first. Non-destructive;
   * exactly-once delivery to a future consumer belongs to a later stage.
   */
  emittedFor(sessionId: string): TaskCandidate[] {
    return [...this.state(sessionId).emitted.values()];
  }
}
