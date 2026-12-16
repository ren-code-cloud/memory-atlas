/**
 * PHASE 16 STAGE 3A — task assessment validation.
 *
 * Fully offline: pure engine checks over synthetic events plus wired
 * collector checks through the real plugin lifecycle. No database, no shared
 * services, no network beyond nothing at all, no LLM. Proves task states,
 * versioning, reopen/split behavior, control-exchange handling, replay
 * idempotence, fingerprint stability, session isolation, and that wired
 * capture behavior is unchanged.
 */
import {
  TaskAssessmentEngine,
  assessmentFingerprint,
  type TaskAssessment,
} from '../src/native-plugin/taskAssessment';
import {
  candidateFingerprint,
  type TaskCandidate,
} from '../src/native-plugin/taskBoundary';
import { NativeSessionCollector } from '../src/native-plugin/pluginCore';

const failures: string[] = [];
let passed = 0;
function check(label: string, ok: boolean, detail?: string): void {
  console.log(`[${ok ? 'PASS' : 'FAIL'}] ${label}${!ok && detail ? ` — ${detail}` : ''}`);
  if (ok) passed += 1;
  else failures.push(label);
}

const SES_A = 'ses_assessment_a';
const SES_B = 'ses_assessment_b';

function candidate(
  sessionId: string,
  seqFirst: number,
  seqLastExclusive: number,
  signal: TaskCandidate['signal'] = 'completion-cue',
  reportedOutcome: TaskCandidate['reportedOutcome'] = 'completed-like',
): TaskCandidate {
  return {
    sessionId,
    seqFirst,
    seqLastExclusive,
    signal,
    explicit: signal === 'explicit-marker',
    reportedOutcome,
    fingerprint: candidateFingerprint(sessionId, seqFirst, seqLastExclusive, signal),
    detail: '',
  };
}

function exchange(
  sessionId: string,
  seqFirst: number,
  seqLastExclusive: number,
  control = false,
  failed = false,
) {
  return { sessionId, seqFirst, seqLastExclusive, control, failed };
}

function summarize(list: TaskAssessment[]): string {
  return list
    .map((entry) => `${entry.state}@[${entry.seqFirst},${entry.seqLastExclusive})v${entry.version}`)
    .join(' + ');
}

async function main(): Promise<void> {
  // --- 1. Birth and in-progress accumulation ----------------------------------
  {
    const engine = new TaskAssessmentEngine();
    const first = engine.observeExchangeClosed(exchange(SES_A, 0, 2));
    const second = engine.observeExchangeClosed(exchange(SES_A, 2, 4));
    check('birth: plain close opens in_progress v1',
      first !== null && first.state === 'in_progress' && first.version === 1 &&
      first.seqFirst === 0 && first.seqLastExclusive === 2);
    check('growth: contiguous close extends the same task with a version bump',
      second !== null && second.state === 'in_progress' && second.version === 2 &&
      second.seqFirst === 0 && second.seqLastExclusive === 4 &&
      engine.assessmentsFor(SES_A).length === 1);
  }

  // --- 2. Candidate merge: completion ------------------------------------------
  {
    const engine = new TaskAssessmentEngine();
    engine.observeExchangeClosed(exchange(SES_A, 0, 2));
    const assessed = engine.noteCandidate(candidate(SES_A, 0, 2));
    check('candidate: same-start cue merges to completion_candidate',
      assessed !== null && assessed.state === 'completion_candidate' &&
      assessed.seqFirst === 0 && assessed.seqLastExclusive === 2 &&
      assessed.explicit === false && assessed.reportedOutcome === 'completed-like');
    check('candidate: signals name the evidence, never content',
      assessed !== null && JSON.stringify(assessed.signals).includes('completion-cue') &&
      !JSON.stringify(assessed).includes('implementation'));
  }

  // --- 3. Contradiction becomes uncertainty, never confidence -------------------
  {
    const engine = new TaskAssessmentEngine();
    const assessed = engine.noteCandidate(candidate(SES_A, 0, 3, 'unresolved-cue', 'unresolved-like'));
    check('contradiction: unresolved outcome maps to uncertain',
      assessed !== null && assessed.state === 'uncertain' &&
      assessed.reportedOutcome === 'unresolved-like');
  }

  // --- 4. Explicit markers anchor explicitly -------------------------------------
  {
    const engine = new TaskAssessmentEngine();
    const assessed = engine.noteCandidate(candidate(SES_A, 0, 4, 'explicit-marker', 'unknown'));
    check('marker: explicit candidate anchors completion_candidate explicitly',
      assessed !== null && assessed.state === 'completion_candidate' && assessed.explicit === true);
  }

  // --- 5. Reopen splits; the assessed original freezes ---------------------------
  {
    const engine = new TaskAssessmentEngine();
    engine.observeExchangeClosed(exchange(SES_A, 0, 2));
    engine.noteCandidate(candidate(SES_A, 0, 2));
    const reopened = engine.observeExchangeClosed(exchange(SES_A, 2, 4));
    const list = engine.assessmentsFor(SES_A);
    check('reopen: continuation splits instead of smearing backwards',
      reopened !== null && reopened.state === 'reopened' && reopened.version === 1 &&
      reopened.seqFirst === 2 && reopened.seqLastExclusive === 4 &&
      list.length === 2 && list[0].seqLastExclusive === 2 &&
      list[0].state === 'completion_candidate');
    const extended = engine.observeExchangeClosed(exchange(SES_A, 4, 5));
    check('reopen: continuation extends with version bumps, original frozen',
      extended !== null && extended.state === 'reopened' && extended.version === 2 &&
      extended.seqFirst === 2 && extended.seqLastExclusive === 5 &&
      engine.assessmentsFor(SES_A)[0].version === 2);
  }

  // --- 6. Reopen after uncertainty ------------------------------------------------
  {
    const engine = new TaskAssessmentEngine();
    engine.noteCandidate(candidate(SES_A, 0, 3, 'unresolved-cue', 'unresolved-like'));
    const reopened = engine.observeExchangeClosed(exchange(SES_A, 3, 5));
    check('reopen: uncertain tasks reopen on continuation too',
      reopened !== null && reopened.state === 'reopened' && reopened.seqFirst === 3);
  }

  // --- 7. Control exchanges are ignored -------------------------------------------
  {
    const engine = new TaskAssessmentEngine();
    engine.observeExchangeClosed(exchange(SES_A, 0, 2));
    engine.noteCandidate(candidate(SES_A, 0, 2));
    const ignored = engine.observeExchangeClosed(exchange(SES_A, 2, 4, true));
    check('control: marker/command exchanges change nothing',
      ignored === null && summarize(engine.assessmentsFor(SES_A)) === 'completion_candidate@[0,2)v2');
  }

  // --- 8. Gaps never merge ----------------------------------------------------------
  {
    const engine = new TaskAssessmentEngine();
    engine.observeExchangeClosed(exchange(SES_A, 0, 2));
    engine.noteCandidate(candidate(SES_A, 0, 2));
    const gapped = engine.observeExchangeClosed(exchange(SES_A, 4, 6));
    check('gap: post-control-span work opens a separate in_progress task',
      gapped !== null && gapped.state === 'in_progress' && gapped.seqFirst === 4 &&
      engine.assessmentsFor(SES_A).length === 2);
  }

  // --- 9. Covering candidates subsume nested fragments -------------------------------
  {
    const engine = new TaskAssessmentEngine();
    engine.observeExchangeClosed(exchange(SES_A, 4, 6));
    const covered = engine.noteCandidate(candidate(SES_A, 2, 8));
    const list = engine.assessmentsFor(SES_A);
    check('subsumption: covering candidate absorbs the nested fragment',
      covered !== null && covered.state === 'completion_candidate' &&
      covered.seqFirst === 2 && covered.seqLastExclusive === 8 && list.length === 1);
  }

  // --- 10. Replay idempotence ----------------------------------------------------------
  {
    const engine = new TaskAssessmentEngine();
    engine.observeExchangeClosed(exchange(SES_A, 0, 2));
    const replayClose = engine.observeExchangeClosed(exchange(SES_A, 0, 2));
    const cand = candidate(SES_A, 0, 2);
    const noted = engine.noteCandidate(cand);
    const replayNote = engine.noteCandidate(cand);
    const final = engine.assessmentsFor(SES_A);
    check('replay: identical closes and candidates change nothing further',
      replayClose === null && noted !== null && replayNote === null &&
      final.length === 1 && final[0].version === 2 &&
      final[0].state === 'completion_candidate');
  }

  // --- 11. Invalid inputs ---------------------------------------------------------------
  {
    const engine = new TaskAssessmentEngine();
    check('invalid: malformed inputs yield null without state',
      engine.observeExchangeClosed(exchange('', 0, 2)) === null &&
      engine.observeExchangeClosed(exchange(SES_A, 2, 2)) === null &&
      engine.observeExchangeClosed(exchange(SES_A, 5, 3)) === null &&
      engine.observeExchangeClosed(exchange(SES_A, -1, 2)) === null &&
      engine.observeExchangeClosed({ sessionId: SES_A, seqFirst: 0.5, seqLastExclusive: 2, control: false, failed: false }) === null &&
      engine.noteCandidate({ ...candidate(SES_A, 0, 2), sessionId: '' }) === null &&
      engine.assessmentsFor(SES_A).length === 0);
  }

  // --- 12. Fingerprint stability and session isolation ------------------------------------
  {
    const fp1 = assessmentFingerprint(SES_A, 0, 2, 1, 'in_progress');
    const fp2 = assessmentFingerprint(SES_A, 0, 2, 1, 'in_progress');
    const fp3 = assessmentFingerprint(SES_A, 0, 2, 2, 'in_progress');
    const fp4 = assessmentFingerprint(SES_B, 0, 2, 1, 'in_progress');
    check('fingerprint: stable, version- and session-sensitive',
      fp1 === fp2 && fp1.length === 64 && fp3 !== fp1 && fp4 !== fp1);
    const a = new TaskAssessmentEngine();
    const b = new TaskAssessmentEngine();
    for (const engine of [a, b]) {
      engine.observeExchangeClosed(exchange(SES_A, 0, 2));
      engine.noteCandidate(candidate(SES_A, 0, 2));
    }
    check('determinism: identical input order yields identical assessments',
      JSON.stringify(a.assessmentsFor(SES_A)) === JSON.stringify(b.assessmentsFor(SES_A)));
    const iso = new TaskAssessmentEngine();
    iso.observeExchangeClosed(exchange(SES_A, 0, 2));
    iso.observeExchangeClosed(exchange(SES_B, 0, 5));
    check('isolation: sessions never share tasks',
      iso.assessmentsFor(SES_A).length === 1 && iso.assessmentsFor(SES_B).length === 1 &&
      iso.assessmentsFor('ses_missing').length === 0);
  }

  // --- 13. Failed exchanges extend without asserting ---------------------------------------
  {
    const engine = new TaskAssessmentEngine();
    const failed = engine.observeExchangeClosed(exchange(SES_A, 0, 2, false, true));
    check('failed close still tracks evidence honestly',
      failed !== null && failed.state === 'in_progress' && failed.signals.includes('exchange-failed'));
  }

  // --- 14. Wired collector lifecycle ----------------------------------------------------------
  {
    const c = new NativeSessionCollector();
    const ses = 'ses_wired_assessment';
    let n = 0;
    const turn = (prompt: string, assistant: string): void => {
      n += 1;
      c.observeUserPrompt(ses, [{ type: 'text', text: prompt }]);
      const mid = `w${n}`;
      c.observeMessageRole(ses, mid, 'assistant');
      c.observeTextPart(ses, { type: 'text', messageID: mid, text: assistant });
      c.closeExchange(ses);
    };
    turn('How should the queue drain behave under load?', 'Working on the approach, still investigating options.');
    turn('Any update on the queue work?', 'The implementation is complete. Tests passed.');
    const assessments = c.assessmentsFor(ses);
    check('wired: two plain turns plus a cue close assess one candidate task',
      assessments.length === 1 && assessments[0].state === 'completion_candidate' &&
      assessments[0].seqFirst === 0 && assessments[0].seqLastExclusive === 4 &&
      assessments[0].version === 2);
    const built = c.buildIngestionPayload(ses);
    check('wired: capture authors/order intact with assessment wired',
      built !== null &&
      JSON.stringify(built.payload.records.map((r) => r.author)) ===
      JSON.stringify(['human', 'agent', 'human', 'agent']) &&
      c.violations(ses).length === 0);
    turn('What did you change for the queue?', 'I updated the drain thresholds slightly.');
    const after = c.assessmentsFor(ses);
    check('wired: follow-up work reopens as a continuation, original frozen',
      after.length === 2 && after[0].seqLastExclusive === 4 &&
      after[1].state === 'reopened' && after[1].seqFirst === 4 && after[1].seqLastExclusive === 6);
  }

  // --- 15. Wired marker flow --------------------------------------------------------------------
  {
    const c = new NativeSessionCollector();
    const ses = 'ses_wired_marker';
    let n = 0;
    const turn = (prompt: string, assistant: string): void => {
      n += 1;
      c.observeUserPrompt(ses, [{ type: 'text', text: prompt }]);
      const mid = `m${n}`;
      c.observeMessageRole(ses, mid, 'assistant');
      c.observeTextPart(ses, { type: 'text', messageID: mid, text: assistant });
      c.closeExchange(ses);
    };
    turn('Audit why the assessment is not appearing.', 'Still reviewing the listing flow.');
    turn('Any findings yet?', 'Reviewing the record query next.');
    turn('/atlas done', 'Understood, wrapping up.');
    turn('Now implement the fix from that audit.', 'Starting on the implementation now.');
    const assessments = c.assessmentsFor(ses);
    check('wired: marker closes its task explicitly; marker exchange ignored; follow-up separate',
      assessments.length === 2 &&
      assessments[0].state === 'completion_candidate' && assessments[0].explicit === true &&
      assessments[0].seqFirst === 0 && assessments[0].seqLastExclusive === 4 &&
      assessments[1].state === 'in_progress' && assessments[1].seqFirst === 6);
    const built = c.buildIngestionPayload(ses);
    check('wired: marker text preserved verbatim in raw capture',
      built !== null && built.payload.records.some((r) => r.content === '/atlas done') &&
      c.violations(ses).length === 0);
  }

  // --- 16. Copies, not live rows -------------------------------------------------------------------
  {
    const engine = new TaskAssessmentEngine();
    engine.observeExchangeClosed(exchange(SES_A, 0, 2));
    const listed = engine.assessmentsFor(SES_A);
    listed[0].state = 'reopened';
    listed[0].seqFirst = 999;
    check('accessor returns copies (caller mutation cannot alter state)',
      engine.assessmentsFor(SES_A)[0].state === 'in_progress' &&
      engine.assessmentsFor(SES_A)[0].seqFirst === 0);
  }

  console.log(failures.length === 0
    ? `\nTASK ASSESSMENT VALIDATION: ${passed} passed, 0 failed`
    : `\nTASK ASSESSMENT VALIDATION: ${failures.length} FAILURE(S)`);
  if (failures.length > 0) process.exitCode = 1;
}

void main();
