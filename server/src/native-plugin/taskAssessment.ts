/**
 * PHASE 16 STAGE 3A — deterministic automatic task-completion assessment.
 *
 * A pure module: no OpenCode SDK objects, no network, no database, no
 * filesystem, no LLM calls, no randomness, no clock. It tracks versioned task
 * assessments over the SAME event stream the boundary detector observes, and
 * answers "what state is each task in?" — never "the work succeeded".
 *
 * Task model: a task is a half-open record range [seqFirst, seqLastExclusive)
 * inside the ORIGINAL Atlas session, exactly as emitted by the boundary
 * detector. This module never invents ranges, sessions, or evidence.
 *
 * Lifecycle rules (all deterministic given the same input order):
 *  - A closed non-control exchange with no covering record opens an
 *    `in_progress` record (version 1). Task birth needs no cue.
 *  - A detector candidate merges by same-start (adopting its assessed state)
 *    or subsumes strictly nested unassessed fragments; disjoint spans coexist.
 *  - A contiguous extension of a terminal record (completion_candidate or
 *    uncertain) SPLITS: the original freezes and a continuation record opens
 *    at the new exchange start as `reopened` version 1. This preserves the
 *    detector's boundary alignment instead of smearing later work backwards.
 *  - Control exchanges (an `/atlas …` command prompt, e.g. the `/atlas done`
 *    marker exchange) are ignored entirely: they belong to no task's evidence
 *    and leave gaps that are never merged across.
 *  - Replays, covered ranges, invalid inputs, and unknown sessions yield null
 *    and change nothing. Every mutation bumps the version by exactly one.
 *
 * Outcome mapping (language evidence only, inherited from the candidate):
 * explicit or completed-like → completion_candidate; unresolved-like →
 * uncertain. Ambiguity never resolves toward confidence.
 */
import { createHash } from 'node:crypto';
import type { TaskCandidate } from './taskBoundary';

/** Version tag baked into every fingerprint; bump when transition rules change. */
export const TASK_ASSESSMENT_VERSION = 'task-assessment-v1';

/** Lifecycle states a task assessment can hold. */
export type TaskAssessmentState =
  | 'in_progress'
  | 'completion_candidate'
  | 'uncertain'
  | 'reopened';

export interface TaskAssessment {
  /** Atlas session id whose record space the range belongs to. */
  sessionId: string;
  /** First record index (inclusive) of the task. */
  seqFirst: number;
  /** One-past-last record index (exclusive) of the task. */
  seqLastExclusive: number;
  /** Assessment revision; 1 at creation, +1 per mutation. */
  version: number;
  state: TaskAssessmentState;
  /** True when the assessment is anchored by an explicit developer marker. */
  explicit: boolean;
  /** Language evidence class inherited from the candidate, if any. */
  reportedOutcome: TaskCandidate['reportedOutcome'];
  /** Ordered unique evidence labels; never conversation content. */
  signals: string[];
  /** Stable idempotency key over version, session, range, version, state. */
  fingerprint: string;
}

/** A closed exchange as observed by the plugin lifecycle. */
export interface AssessmentExchangeInput {
  sessionId: string;
  /** Turn index where this exchange's records begin. */
  seqFirst: number;
  /** Turn index one past this exchange's last record. */
  seqLastExclusive: number;
  /** True when the exchange closed via an error path. */
  failed: boolean;
  /**
   * True when the exchange's prompt was an `/atlas …` command (marker or
   * decision command). Control exchanges carry no task evidence and are
   * ignored; their records remain in raw capture for future ranges.
   */
  control: boolean;
}

function validSession(sessionId: string): boolean {
  return typeof sessionId === 'string' && sessionId.length > 0;
}

function validRange(seqFirst: number, seqLastExclusive: number): boolean {
  return Number.isInteger(seqFirst) &&
    Number.isInteger(seqLastExclusive) &&
    seqFirst >= 0 &&
    seqFirst < seqLastExclusive;
}

/** Stable idempotency key for identical assessment inputs. */
export function assessmentFingerprint(
  sessionId: string,
  seqFirst: number,
  seqLastExclusive: number,
  version: number,
  state: TaskAssessmentState,
): string {
  return createHash('sha256')
    .update(
      `${TASK_ASSESSMENT_VERSION}\n${sessionId}\n${seqFirst}\n${seqLastExclusive}\n${version}\n${state}`,
      'utf8',
    )
    .digest('hex');
}

function assessedStateFor(candidate: TaskCandidate): {
  state: TaskAssessmentState;
  explicit: boolean;
  reportedOutcome: TaskCandidate['reportedOutcome'];
} {
  if (candidate.explicit) {
    return { state: 'completion_candidate', explicit: true, reportedOutcome: candidate.reportedOutcome };
  }
  if (candidate.reportedOutcome === 'unresolved-like') {
    return { state: 'uncertain', explicit: false, reportedOutcome: candidate.reportedOutcome };
  }
  return { state: 'completion_candidate', explicit: false, reportedOutcome: candidate.reportedOutcome };
}

function withFingerprint(record: Omit<TaskAssessment, 'fingerprint'>): TaskAssessment {
  return {
    ...record,
    fingerprint: assessmentFingerprint(
      record.sessionId,
      record.seqFirst,
      record.seqLastExclusive,
      record.version,
      record.state,
    ),
  };
}

function mergeSignals(current: string[], extra: string[]): string[] {
  const merged = [...current];
  for (const signal of extra) {
    if (!merged.includes(signal)) merged.push(signal);
  }
  return merged;
}

/**
 * In-memory task assessment engine. One instance may serve many sessions;
 * per-session record lists keep sessions isolated. Every method is total:
 * malformed, stale, replayed, or ambiguous inputs yield null, never an
 * exception, so assessment use can never break the capture path.
 */
export class TaskAssessmentEngine {
  private readonly tasks = new Map<string, TaskAssessment[]>();

  private records(sessionId: string): TaskAssessment[] {
    let list = this.tasks.get(sessionId);
    if (list === undefined) {
      list = [];
      this.tasks.set(sessionId, list);
    }
    return list;
  }

  private replace(sessionId: string, updated: Omit<TaskAssessment, 'fingerprint'>): TaskAssessment {
    // Matched by task start + predecessor version only: extensions change the
    // range end, so matching on the end would duplicate instead of replacing.
    // Starts are unique per session (same-start updates merge; gaps birth new
    // starts; creations look for the impossible version 0 and append).
    const list = this.records(sessionId);
    const complete = withFingerprint(updated);
    const index = list.findIndex((entry) =>
      entry.seqFirst === complete.seqFirst && entry.version === complete.version - 1);
    const copy = { ...complete, signals: [...complete.signals] };
    if (index >= 0) list[index] = copy;
    else list.push(copy);
    return { ...copy, signals: [...copy.signals] };
  }

  /**
   * Folds one detector candidate into the assessed task set. Same-start
   * replays are idempotent; same-start updates merge; strictly nested
   * unassessed fragments are subsumed (their ranges survive inside the bigger
   * range); disjoint spans coexist untouched.
   */
  noteCandidate(candidate: TaskCandidate): TaskAssessment | null {
    if (!validSession(candidate.sessionId)) return null;
    if (!validRange(candidate.seqFirst, candidate.seqLastExclusive)) return null;
    const list = this.records(candidate.sessionId);
    const assessed = assessedStateFor(candidate);

    const sameStart = [...list].reverse().find((entry) => entry.seqFirst === candidate.seqFirst);
    if (sameStart !== undefined) {
      if (sameStart.seqLastExclusive === candidate.seqLastExclusive &&
          sameStart.explicit === assessed.explicit &&
          sameStart.reportedOutcome === assessed.reportedOutcome &&
          sameStart.state === assessed.state) {
        return null;
      }
      const merged: Omit<TaskAssessment, 'fingerprint'> = {
        sessionId: candidate.sessionId,
        seqFirst: candidate.seqFirst,
        seqLastExclusive: Math.max(sameStart.seqLastExclusive, candidate.seqLastExclusive),
        version: sameStart.version + 1,
        state: assessed.state,
        explicit: sameStart.explicit || assessed.explicit,
        reportedOutcome: assessed.reportedOutcome,
        signals: mergeSignals(sameStart.signals, [candidate.signal]),
      };
      return this.replace(candidate.sessionId, merged);
    }

    // Subsume unassessed fragments strictly inside the new assessed range so
    // overlapping working state cannot linger beside its own assessment.
    const kept = list.filter((entry) =>
      entry.sessionId !== candidate.sessionId ||
      entry.state !== 'in_progress' ||
      !(entry.seqFirst >= candidate.seqFirst && entry.seqLastExclusive <= candidate.seqLastExclusive));
    if (kept.length !== list.length) this.tasks.set(candidate.sessionId, kept);

    const created: Omit<TaskAssessment, 'fingerprint'> = {
      sessionId: candidate.sessionId,
      seqFirst: candidate.seqFirst,
      seqLastExclusive: candidate.seqLastExclusive,
      version: 1,
      state: assessed.state,
      explicit: assessed.explicit,
      reportedOutcome: assessed.reportedOutcome,
      signals: [candidate.signal],
    };
    return this.replace(candidate.sessionId, created);
  }

  /**
   * Folds one closed exchange into the assessed task set. Control exchanges
   * are ignored. A close that extends a terminal record splits a continuation
   * (`reopened` from the new exchange start); a close that extends an
   * in-progress record grows it; anything covered, gapped, or session-foreign
   * yields null.
   */
  observeExchangeClosed(input: AssessmentExchangeInput): TaskAssessment | null {
    if (!validSession(input.sessionId)) return null;
    if (!validRange(input.seqFirst, input.seqLastExclusive)) return null;
    if (input.control) return null;
    const list = this.records(input.sessionId);
    const owner = [...list].reverse().find((entry) => entry.seqFirst <= input.seqFirst);
    if (owner === undefined) {
      const created: Omit<TaskAssessment, 'fingerprint'> = {
        sessionId: input.sessionId,
        seqFirst: input.seqFirst,
        seqLastExclusive: input.seqLastExclusive,
        version: 1,
        state: 'in_progress',
        explicit: false,
        reportedOutcome: 'unknown',
        signals: input.failed ? ['exchange-failed'] : [],
      };
      return this.replace(input.sessionId, created);
    }
    // Covered (replay) or gapped (control spans in between): never merge.
    if (input.seqLastExclusive <= owner.seqLastExclusive) return null;
    if (input.seqFirst > owner.seqLastExclusive) {
      const created: Omit<TaskAssessment, 'fingerprint'> = {
        sessionId: input.sessionId,
        seqFirst: input.seqFirst,
        seqLastExclusive: input.seqLastExclusive,
        version: 1,
        state: 'in_progress',
        explicit: false,
        reportedOutcome: 'unknown',
        signals: input.failed ? ['exchange-failed'] : [],
      };
      return this.replace(input.sessionId, created);
    }
    // Contiguous extension of the owning record.
    if (owner.state === 'completion_candidate' || owner.state === 'uncertain') {
      // Split: the assessed original freezes; continuation reopens from here.
      const continuation: Omit<TaskAssessment, 'fingerprint'> = {
        sessionId: input.sessionId,
        seqFirst: input.seqFirst,
        seqLastExclusive: input.seqLastExclusive,
        version: 1,
        state: 'reopened',
        explicit: false,
        reportedOutcome: 'unknown',
        signals: ['reopened', ...(input.failed ? ['exchange-failed'] : [])],
      };
      return this.replace(input.sessionId, continuation);
    }
    const extended: Omit<TaskAssessment, 'fingerprint'> = {
      ...owner,
      seqLastExclusive: input.seqLastExclusive,
      version: owner.version + 1,
      signals: mergeSignals(owner.signals, [
        'range-extended',
        ...(input.failed ? ['exchange-failed'] : []),
      ]),
    };
    return this.replace(input.sessionId, extended);
  }

  /** Assessed tasks for one session, oldest first. Returns copies. */
  assessmentsFor(sessionId: string): TaskAssessment[] {
    return (this.tasks.get(sessionId) ?? []).map((entry) => ({ ...entry, signals: [...entry.signals] }));
  }
}
