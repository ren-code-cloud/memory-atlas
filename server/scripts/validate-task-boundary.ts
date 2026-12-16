/**
 * PHASE 16 STAGE 1 — task-boundary detection validation.
 *
 * Pure in-memory fixtures: no database, no network, no filesystem, no LLM.
 * Proves explicit markers, completion cues, negation handling, ambiguity
 * conservatism, exactly-once emission, session isolation, range validity, and
 * that the wired collector's capture behavior is unchanged.
 */
import {
  TaskBoundaryDetector,
  candidateFingerprint,
  classifyCompletion,
  isTaskMarker,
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

const SES_A = 'ses_task_boundary_a';
const SES_B = 'ses_task_boundary_b';

function closed(
  detector: TaskBoundaryDetector,
  sessionId: string,
  seqFirst: number,
  seqLastExclusive: number,
  assistantText: string,
  failed = false,
): TaskCandidate[] {
  return detector.observeExchangeClosed({ sessionId, seqFirst, seqLastExclusive, assistantText, failed });
}

function main(): void {
  // --- Marker recognition ----------------------------------------------------
  check('marker: exact "/atlas done" recognized',
    isTaskMarker('/atlas done') && isTaskMarker('  /ATLAS DONE  '));
  check('marker: trailing note accepted but ordinary text rejected',
    isTaskMarker('/atlas done after the fix') && !isTaskMarker('/atlas') &&
    !isTaskMarker('/atlas status') && !isTaskMarker('atlas done') &&
    !isTaskMarker('please say /atlas done later today'));
  check('marker: "/atlas donuts" and prose mentioning done are not markers',
    !isTaskMarker('/atlas donuts') && !isTaskMarker('The task is done'));

  // --- 1. Explicit marker produces the expected candidate --------------------
  {
    const d = new TaskBoundaryDetector();
    closed(d, SES_A, 0, 2, 'Working on the fix, still investigating.');
    const out = d.observeUserPrompt({ sessionId: SES_A, seqStart: 2, text: '/atlas done' });
    check('marker: emits one explicit candidate over the preceding range',
      out.length === 1 && out[0].seqFirst === 0 && out[0].seqLastExclusive === 2 &&
      out[0].signal === 'explicit-marker' && out[0].explicit === true &&
      out[0].sessionId === SES_A);
    check('marker: outcome stays unknown (boundary only, never success)',
      out.length === 1 && out[0].reportedOutcome === 'unknown');
    check('marker: detail carries no conversation content',
      out.length === 1 && !out[0].detail.includes('fix') && out[0].detail.includes('/atlas done'));
  }

  // --- 2. Marker replayed twice does not duplicate ---------------------------
  {
    const d = new TaskBoundaryDetector();
    closed(d, SES_A, 0, 2, 'Looking into it.');
    const first = d.observeUserPrompt({ sessionId: SES_A, seqStart: 2, text: '/atlas done' });
    const replay = d.observeUserPrompt({ sessionId: SES_A, seqStart: 2, text: '/atlas done' });
    check('marker: replay emits nothing (fingerprint dedup)',
      first.length === 1 && replay.length === 0 && d.emittedFor(SES_A).length === 1);
  }

  // --- 3. Positive completion cue recognized ---------------------------------
  {
    const d = new TaskBoundaryDetector();
    const out = closed(d, SES_A, 0, 3, 'The implementation is complete. Tests passed with no failures.');
    check('cue: implementation-complete + tests-passed emit one inferred candidate',
      out.length === 1 && out[0].signal === 'completion-cue' && out[0].explicit === false &&
      out[0].reportedOutcome === 'completed-like' && out[0].seqFirst === 0 && out[0].seqLastExclusive === 3);
  }

  // --- 4. Negated completion language is not a false positive ----------------
  {
    const d = new TaskBoundaryDetector();
    const out = closed(d, SES_A, 0, 2, 'The fix is not finished yet. Still working on it.');
    check('negation: "not finished yet" emits nothing', out.length === 0);
    const d2 = new TaskBoundaryDetector();
    const out2 = closed(d2, SES_A, 0, 2, 'I will verify the fix is complete tomorrow.');
    check('negation: future intent ("will verify ... tomorrow") emits nothing', out2.length === 0);
    const d3 = new TaskBoundaryDetector();
    const out3 = closed(d3, SES_A, 0, 2, 'Did the tests fail? Let me check the output.');
    check('interrogative: "Did the tests fail?" emits nothing', out3.length === 0);
  }

  // --- 5. Ordinary progress update signals nothing ---------------------------
  {
    const d = new TaskBoundaryDetector();
    const out = closed(d, SES_A, 0, 2, 'Working on the fix now. Next I will run the suite and update the docs.');
    check('progress update emits nothing', out.length === 0 && d.taskStartFor(SES_A) === 0);
  }

  // --- 6. Audit with no code changes is a task --------------------------------
  {
    const d = new TaskBoundaryDetector();
    const out = closed(d, SES_A, 0, 4,
      'The audit is complete. The assessment is missing because the flag defaults to false. No code was changed.');
    check('audit-complete cue emits a candidate without requiring code changes',
      out.length === 1 && out[0].reportedOutcome === 'completed-like');
  }

  // --- 7. Failed/unresolved investigation is not misreported as success ------
  {
    const d = new TaskBoundaryDetector();
    const out = closed(d, SES_A, 0, 3, 'The issue remains unresolved. Tests are still failing on main.');
    check('unresolved language emits an unresolved-like candidate, never completed-like',
      out.length === 1 && out[0].signal === 'unresolved-cue' && out[0].reportedOutcome === 'unresolved-like');
    const d2 = new TaskBoundaryDetector();
    const out2 = closed(d2, SES_A, 0, 3, 'The implementation is complete but tests still fail on main.');
    check('mixed signals resolve conservatively to unresolved-like',
      out2.length === 1 && out2[0].reportedOutcome === 'unresolved-like');
    const d3 = new TaskBoundaryDetector();
    const out3 = closed(d3, SES_A, 0, 2, 'Partial output before the crash.', true);
    check('failed exchange emits nothing (no success claim from failure)',
      out3.length === 0);
  }

  // --- 8. Two distinct tasks, one session: distinct non-overlapping ranges ---
  {
    const d = new TaskBoundaryDetector();
    const first = closed(d, SES_A, 0, 3, 'The audit is complete. Findings above.');
    const second = closed(d, SES_A, 3, 6, 'The implementation is complete. Tests passed.');
    check('two explicit task closes yield contiguous non-overlapping ranges',
      first.length === 1 && second.length === 1 &&
      first[0].seqFirst === 0 && first[0].seqLastExclusive === 3 &&
      second[0].seqFirst === 3 && second[0].seqLastExclusive === 6 &&
      first[0].fingerprint !== second[0].fingerprint);
  }

  // --- 9. Follow-up without evidence continues the same task ------------------
  {
    const d = new TaskBoundaryDetector();
    closed(d, SES_A, 0, 2, 'Here is a first sketch of the approach.');
    const follow = d.observeUserPrompt({ sessionId: SES_A, seqStart: 2, text: 'Can you explain that differently?' });
    const continued = closed(d, SES_A, 2, 4, 'The implementation is complete.');
    check('follow-up emits no boundary; later cue covers the whole task range',
      follow.length === 0 && continued.length === 1 &&
      continued[0].seqFirst === 0 && continued[0].seqLastExclusive === 4);
  }

  // --- 10. Repeated session.idle (re-fed close) does not duplicate -----------
  {
    const d = new TaskBoundaryDetector();
    const first = closed(d, SES_A, 0, 2, 'The implementation is complete.');
    const replay = closed(d, SES_A, 0, 2, 'The implementation is complete.');
    check('re-fed identical close emits nothing (cursor already advanced)',
      first.length === 1 && replay.length === 0 && d.emittedFor(SES_A).length === 1);
  }

  // --- 11. Ranges ordered and session-consistent ------------------------------
  {
    const d = new TaskBoundaryDetector();
    check('invalid ranges emit nothing (empty, inverted, negative, non-integer)',
      closed(d, SES_A, 2, 2, 'The implementation is complete.').length === 0 &&
      closed(d, SES_A, 5, 3, 'The implementation is complete.').length === 0 &&
      closed(d, SES_A, -1, 2, 'The implementation is complete.').length === 0 &&
      closed(d, SES_A, 0.5, 2, 'The implementation is complete.').length === 0 &&
      closed(d, '', 0, 2, 'The implementation is complete.').length === 0);
    check('cursor untouched by invalid inputs', d.taskStartFor(SES_A) === 0);
  }

  // --- 12. Identical inputs, identical fingerprints ---------------------------
  {
    const fp1 = candidateFingerprint(SES_A, 0, 3, 'completion-cue');
    const fp2 = candidateFingerprint(SES_A, 0, 3, 'completion-cue');
    const fp3 = candidateFingerprint(SES_A, 0, 3, 'explicit-marker');
    check('fingerprint stable and signal-sensitive',
      fp1 === fp2 && fp1.length === 64 && fp3 !== fp1);
  }

  // --- 13. Sessions isolated despite equal sequence numbers -------------------
  {
    const d = new TaskBoundaryDetector();
    const a = closed(d, SES_A, 0, 2, 'The implementation is complete.');
    const b = closed(d, SES_B, 0, 2, 'The implementation is complete.');
    check('equal ranges in different sessions emit distinct candidates',
      a.length === 1 && b.length === 1 && a[0].fingerprint !== b[0].fingerprint &&
      d.taskStartFor(SES_A) === 2 && d.taskStartFor(SES_B) === 2);
  }

  // --- 14. Missing/ambiguous evidence handled conservatively ------------------
  {
    const d = new TaskBoundaryDetector();
    check('empty assistant text emits nothing',
      closed(d, SES_A, 0, 2, '').length === 0 &&
      closed(d, SES_A, 0, 2, '   ').length === 0);
    check('marker as the very first prompt closes nothing (no prior task)',
      d.observeUserPrompt({ sessionId: SES_A, seqStart: 0, text: '/atlas done' }).length === 0);
  }

  // --- 15. Capture ordering and failure recovery unaffected -------------------
  {
    const c = new NativeSessionCollector();
    const ses = 'ses_wired01';
    c.observeUserPrompt(ses, [{ type: 'text', text: 'Fix the login redirect bug.' }]);
    c.observeMessageRole(ses, 'msgA', 'assistant');
    c.observeTextPart(ses, { type: 'text', messageID: 'msgA', text: 'The implementation is complete. Tests passed.' });
    c.closeExchange(ses);
    const built = c.buildIngestionPayload(ses);
    check('wired close preserves human → agent ordering and content',
      built !== null &&
      JSON.stringify(built.payload.records.map((r) => r.author)) === JSON.stringify(['human', 'agent']) &&
      built.payload.records[1].content === 'The implementation is complete. Tests passed.');
    const candidates = c.candidatesFor(ses);
    check('wired close proposes exactly one candidate over records [0, 2)',
      candidates.length === 1 && candidates[0].seqFirst === 0 && candidates[0].seqLastExclusive === 2 &&
      candidates[0].signal === 'completion-cue');
    check('candidate ranges match finalized record sequences',
      built !== null && candidates.length === 1 &&
      candidates[0].seqLastExclusive === built.payload.records.length);
    check('payload passes existing domain validators', c.violations(ses).length === 0);

    // Marker path through the real collector. A fresh task with no cue is
    // closed explicitly: the marker covers the preceding range, and the marker
    // exchange itself opens the next task (raw capture keeps it verbatim).
    const g = new NativeSessionCollector();
    const gs = 'ses_marker01';
    g.observeUserPrompt(gs, [{ type: 'text', text: 'Look into the redirect bug.' }]);
    g.observeMessageRole(gs, 'msgC', 'assistant');
    g.observeTextPart(gs, { type: 'text', messageID: 'msgC', text: 'Looking into it now.' });
    g.closeExchange(gs);
    check('unmarked progress close emits no candidate', g.candidatesFor(gs).length === 0);
    g.observeUserPrompt(gs, [{ type: 'text', text: '/atlas done' }]);
    g.observeMessageRole(gs, 'msgD', 'assistant');
    g.observeTextPart(gs, { type: 'text', messageID: 'msgD', text: 'Understood, wrapping up.' });
    g.closeExchange(gs);
    const marked = g.candidatesFor(gs);
    check('marker closes the prior task explicitly over [0, 2)',
      marked.length === 1 && marked[0].signal === 'explicit-marker' &&
      marked[0].seqFirst === 0 && marked[0].seqLastExclusive === 2);
    const rebuilt = g.buildIngestionPayload(gs);
    check('marker text remains verbatim in raw capture (raw guarantee preserved)',
      rebuilt !== null && rebuilt.payload.records.some((r) => r.content === '/atlas done'));
    g.observeUserPrompt(gs, [{ type: 'text', text: 'Next: check the docs.' }]);
    g.observeMessageRole(gs, 'msgE', 'assistant');
    g.observeTextPart(gs, { type: 'text', messageID: 'msgE', text: 'The docs migration is complete.' });
    g.closeExchange(gs);
    const after = g.candidatesFor(gs);
    check('post-marker cue opens the next task at the marker exchange (range starts at 2)',
      after.length === 2 && after[1].signal === 'completion-cue' &&
      after[1].seqFirst === 2 && after[1].seqLastExclusive === 6);

    // Failure path unchanged.
    const f = new NativeSessionCollector();
    f.observeUserPrompt(ses, [{ type: 'text', text: 'do a thing' }]);
    f.closeExchange(ses, 'provider exploded (upstream 500)');
    check('failure path still human + system with no candidate',
      JSON.stringify(f.buildIngestionPayload(ses)?.payload.records.map((r) => r.author)) ===
      JSON.stringify(['human', 'system']) && f.candidatesFor(ses).length === 0);
    check('unknown session yields no candidates', c.candidatesFor('ses_missing')!.length === 0);
  }

  // --- Classifier spot checks --------------------------------------------------
  check('classify: negated audit ("audit is not complete yet") is null',
    classifyCompletion('The audit is not complete yet.') === null);
  check('classify: "Tests passed with no failures" stays positive (bare "no" is not a veto)',
    classifyCompletion('Tests passed with no failures.')?.outcome === 'completed-like');

  // --- B-1: contradictory completion evidence (Stage 1.1 hardening) --------------
  {
    const d = new TaskBoundaryDetector();
    const out = closed(d, SES_A, 0, 3, 'I thought the task was complete, but tests fail.');
    check('B-1: "thought complete, but tests fail" is not completed-like',
      out.length === 1 && out[0].reportedOutcome === 'unresolved-like');
    const d2 = new TaskBoundaryDetector();
    const out2 = closed(d2, SES_A, 0, 3, 'Tests passed, but the fix is not working.');
    check('B-1: "tests passed, but fix not working" is not completed-like',
      out2.length === 1 && out2[0].reportedOutcome === 'unresolved-like');
    const d3 = new TaskBoundaryDetector();
    const out3 = closed(d3, SES_A, 0, 3, 'The fix was failing earlier, but it now passes all tests.');
    check('B-1: resolved-afterward failure stays completed-like',
      out3.length === 1 && out3[0].reportedOutcome === 'completed-like');
    const d4 = new TaskBoundaryDetector();
    const out4 = closed(d4, SES_A, 0, 2, 'The implementation is complete. Tests passed.');
    check('B-1: clean completion language stays completed-like',
      out4.length === 1 && out4[0].reportedOutcome === 'completed-like');
    const d5 = new TaskBoundaryDetector();
    const out5 = closed(d5, SES_A, 0, 2, 'The fix is not working.');
    check('B-1: standalone failure keeps veto behavior (silent)',
      out5.length === 0);
    const d6 = new TaskBoundaryDetector();
    const out6 = closed(d6, SES_A, 0, 2, 'Could this be considered done?');
    check('B-1: question veto retained', out6.length === 0);
    const d7 = new TaskBoundaryDetector();
    const out7 = closed(d7, SES_A, 0, 3, 'The deployment failed. Investigating the cause now.');
    check('B-1: bare failure report without completion language stays unresolved-like, never completed',
      out7.length === 1 && out7[0].reportedOutcome === 'unresolved-like');
  }

  // --- B-2: descriptive prose mentioning done (Stage 1.1 hardening) -------------
  {
    const d = new TaskBoundaryDetector();
    check('B-2: "Mark the task done in the docs." is not task evidence',
      closed(d, SES_A, 0, 2, 'Mark the task done in the docs.').length === 0);
    check('B-2: "The docs should explain when a task is considered done." stays silent',
      closed(d, SES_A, 0, 2, 'The docs should explain when a task is considered done.').length === 0);
    check('B-2: terse report "Task done." still recognized',
      classifyCompletion('Task done.')?.outcome === 'completed-like');
    check('B-2: "The task is done." still recognized',
      classifyCompletion('The task is done.')?.outcome === 'completed-like');
  }

  // --- B-5: lifecycle regression tests (Stage 1.1) ------------------------------
  {
    // A. Dispose (markFinalized) immediately after an explicit marker.
    const c = new NativeSessionCollector();
    const ses = 'ses_dispose_marker';
    c.observeUserPrompt(ses, [{ type: 'text', text: 'Audit the login flow.' }]);
    c.observeMessageRole(ses, 'msgA', 'assistant');
    c.observeTextPart(ses, { type: 'text', messageID: 'msgA', text: 'Still reviewing the flow.' });
    c.closeExchange(ses);
    c.observeUserPrompt(ses, [{ type: 'text', text: '/atlas done' }]);
    const beforeDispose = c.candidatesFor(ses);
    c.markFinalized(ses);
    check('B-5A: dispose after marker emits no extra candidate',
      beforeDispose.length === 1 && beforeDispose[0].signal === 'explicit-marker' &&
      c.candidatesFor(ses).length === 1);
    check('B-5A: finalize-once still suppresses the payload after dispose',
      c.buildIngestionPayload(ses) === null);

    // B1. Failed exchange, then a marker: failure stays silent, marker closes.
    const f = new NativeSessionCollector();
    const fs = 'ses_error_marker';
    f.observeUserPrompt(fs, [{ type: 'text', text: 'Fix the redirect.' }]);
    f.closeExchange(fs, 'provider exploded (upstream 500)');
    check('B-5B: failed exchange proposes nothing', f.candidatesFor(fs).length === 0);
    f.observeUserPrompt(fs, [{ type: 'text', text: '/atlas done' }]);
    f.observeMessageRole(fs, 'msgB', 'assistant');
    f.observeTextPart(fs, { type: 'text', messageID: 'msgB', text: 'Noted.' });
    f.closeExchange(fs);
    const fMarked = f.candidatesFor(fs);
    check('B-5B: marker after failure closes explicitly without completed-like mislabel',
      fMarked.length === 1 && fMarked[0].signal === 'explicit-marker' &&
      fMarked[0].reportedOutcome === 'unknown' &&
      fMarked[0].seqFirst === 0 && fMarked[0].seqLastExclusive === 2);

    // B2. Marker, then an error close on the marker exchange: no second candidate.
    const g = new NativeSessionCollector();
    const gs = 'ses_marker_error';
    g.observeUserPrompt(gs, [{ type: 'text', text: 'Check the flow.' }]);
    g.observeMessageRole(gs, 'msgC', 'assistant');
    g.observeTextPart(gs, { type: 'text', messageID: 'msgC', text: 'Looking into it.' });
    g.closeExchange(gs);
    g.observeUserPrompt(gs, [{ type: 'text', text: '/atlas done' }]);
    g.closeExchange(gs, 'provider exploded (upstream 500)');
    const gMarked = g.candidatesFor(gs);
    check('B-5B: error close on the marker exchange adds no candidate and keeps the boundary',
      gMarked.length === 1 && gMarked[0].signal === 'explicit-marker' &&
      gMarked[0].seqFirst === 0 && gMarked[0].seqLastExclusive === 2);
    const gPayload = g.buildIngestionPayload(gs);
    check('B-5B: marker exchange failure records stay honest (human + system)',
      gPayload !== null &&
      JSON.stringify(gPayload.payload.records.map((r) => r.author)) ===
      JSON.stringify(['human', 'agent', 'human', 'system']));
  }

  console.log(failures.length === 0
    ? `\nTASK BOUNDARY VALIDATION: ${passed} passed, 0 failed`
    : `\nTASK BOUNDARY VALIDATION: ${failures.length} FAILURE(S)`);
  if (failures.length > 0) process.exitCode = 1;
}

void main();
