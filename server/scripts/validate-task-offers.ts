/**
 * PHASE 16 STAGE 2C — task capture-choice workflow validation.
 *
 * Fully offline: pure grammar/engine checks, wired-collector checks, direct
 * request-validation checks, and an in-process ephemeral-port HTTP check of
 * the range-understanding route against a fake store. No database, no shared
 * services, no network beyond loopback-to-self, no LLM (mock providers only).
 */
import {
  TaskOfferEngine,
  parseAtlasCommand,
  resolveTaskRange,
} from '../src/native-plugin/taskOffers';
import {
  candidateFingerprint,
} from '../src/native-plugin/taskBoundary';
import { NativeSessionCollector } from '../src/native-plugin/pluginCore';
import { parseUnderstandRange } from '../src/api/requestValidation';
import type { MemoryAtlasStore } from '../src/application/ports';
import type { RawRecord, Session } from '../../src/domain';

const failures: string[] = [];
let passed = 0;
function check(label: string, ok: boolean, detail?: string): void {
  console.log(`[${ok ? 'PASS' : 'FAIL'}] ${label}${!ok && detail ? ` — ${detail}` : ''}`);
  if (ok) passed += 1;
  else failures.push(label);
}

function candidate(
  sessionId: string,
  seqFirst: number,
  seqLastExclusive: number,
  signal: 'explicit-marker' | 'completion-cue' | 'unresolved-cue' = 'completion-cue',
) {
  return {
    sessionId,
    seqFirst,
    seqLastExclusive,
    signal,
    explicit: signal === 'explicit-marker',
    reportedOutcome: 'unknown' as const,
    fingerprint: candidateFingerprint(sessionId, seqFirst, seqLastExclusive, signal),
    detail: '',
  };
}

async function main(): Promise<void> {
  // --- 1. Strict grammar ------------------------------------------------------
  check('grammar: all five verbs parse (case/whitespace tolerant)',
    parseAtlasCommand('/atlas done')?.verb === 'done' &&
    parseAtlasCommand('  /ATLAS CAPTURE  ')?.verb === 'capture' &&
    parseAtlasCommand('/atlas only')?.verb === 'only' &&
    parseAtlasCommand('/Atlas Later')?.verb === 'later' &&
    parseAtlasCommand('/atlas status')?.verb === 'status');
  check('grammar: trailing arguments accepted and ignored',
    parseAtlasCommand('/atlas capture please')?.verb === 'capture');
  check('grammar: bare /atlas, unknown verbs, and non-commands rejected',
    parseAtlasCommand('/atlas') === null &&
    parseAtlasCommand('/atlas status-report') === null &&
    parseAtlasCommand('/atlas delete everything') === null &&
    parseAtlasCommand('') === null);
  check('grammar: quoted/explanatory/multi-sentence mentions never match',
    parseAtlasCommand('please run /atlas capture for me') === null &&
    parseAtlasCommand('Type "/atlas done" when finished.') === null &&
    parseAtlasCommand('First fix the bug. Then /atlas capture.') === null &&
    parseAtlasCommand('/atlas capture\nSecond line here.') !== null &&
    parseAtlasCommand('Hey /atlas status?') === null);
  check('grammar: done stays consistent with the boundary marker',
    parseAtlasCommand('/atlas done') !== null);

  // --- 2. Offer engine ---------------------------------------------------------
  {
    const engine = new TaskOfferEngine();
    const ses = 'ses_engine_a';
    engine.noteCandidates(ses, [candidate(ses, 0, 2), candidate(ses, 0, 2)]);
    engine.noteCandidates('ses_engine_foreign', [candidate('ses_engine_foreign', 0, 2)]);
    check('engine: duplicate intake deduped, foreign session filtered',
      engine.status(ses).length === 1 && engine.status('ses_engine_foreign').length === 1);

    const first = engine.evaluateOffer(ses);
    engine.noteCandidates(ses, [candidate(ses, 2, 4)]);
    const blocked = engine.evaluateOffer(ses);
    check('engine: at most one active offer per session',
      first !== null && blocked === null && engine.status(ses).filter((o) => o.decision === 'offered').length === 1);

    const decided = engine.decide(ses, 'capture');
    check('engine: capture decides the active offer',
      decided.acted && decided.action === 'capture-requested');
    const repeat = engine.decide(ses, 'capture');
    check('engine: second capture acts on the next pending candidate (no duplication)',
      repeat.acted && repeat.action === 'capture-requested' &&
      repeat.fingerprint === candidate(ses, 2, 4).fingerprint &&
      engine.evaluateOffer(ses) === null);
    const solo = new TaskOfferEngine();
    solo.noteCandidates(ses, [candidate(ses, 0, 2)]);
    solo.decide(ses, 'capture');
    check('engine: duplicate capture on the same candidate is a safe no-op',
      !solo.decide(ses, 'capture').acted);
    const revokeNo = solo.decide(ses, 'no');
    check('engine: No after capture revokes the unstarted request',
      revokeNo.acted && revokeNo.action === 'deferred' && revokeNo.via === 'no' &&
      solo.dueForExecution(ses).length === 0);
    const revokeOnly = (() => {
      const e = new TaskOfferEngine();
      e.noteCandidates(ses, [candidate(ses, 0, 2)]);
      e.decide(ses, 'capture');
      return e.decide(ses, 'only');
    })();
    check('engine: Only after capture revokes without execution',
      revokeOnly.acted && revokeOnly.action === 'handled-only');
    const revokeExecuting = (() => {
      const e = new TaskOfferEngine();
      e.noteCandidates(ses, [candidate(ses, 0, 2)]);
      e.decide(ses, 'capture');
      const fp = candidate(ses, 0, 2).fingerprint;
      e.beginExecution(fp);
      return e.decide(ses, 'no');
    })();
    check('engine: No during execution cannot un-run (safe no-op)',
      !revokeExecuting.acted);
    const revokeDone = (() => {
      const e = new TaskOfferEngine();
      e.noteCandidates(ses, [candidate(ses, 0, 2)]);
      e.decide(ses, 'capture');
      const fp = candidate(ses, 0, 2).fingerprint;
      e.beginExecution(fp);
      e.finishExecution(fp, true);
      return e.decide(ses, 'later');
    })();
    check('engine: Later after a completed run cannot revoke history',
      !revokeDone.acted);

    const engine2 = new TaskOfferEngine();
    engine2.noteCandidates(ses, [candidate(ses, 0, 2)]);
    const only = engine2.decide(ses, 'only');
    const later = engine2.decide(ses, 'later');
    check('engine: only/later resolve without execution state',
      only.acted && later.acted === false);
    const engine3 = new TaskOfferEngine();
    engine3.noteCandidates(ses, [candidate(ses, 0, 2)]);
    engine3.decide(ses, 'later');
    const redecide = engine3.decide(ses, 'capture');
    check('engine: deferred candidate re-decided explicitly afterwards',
      redecide.acted && redecide.action === 'capture-requested');

    const engine4 = new TaskOfferEngine();
    check('engine: no candidates is a safe no-op',
      !engine4.decide(ses, 'capture').acted && engine4.evaluateOffer(ses) === null);
    check('engine: cross-session decide rejected',
      !engine4.decide('ses_engine_other', 'capture').acted);

    const status = engine.status(ses);
    const keys = new Set(status.flatMap((entry) => Object.keys(entry)));
    check('engine: status is metadata-only (no content fields)',
      status.length > 0 && !keys.has('content') && !keys.has('text') && keys.has('fingerprint'));

    const fp = candidate(ses, 0, 2).fingerprint;
    const engine5 = new TaskOfferEngine();
    engine5.noteCandidates(ses, [candidate(ses, 0, 2)]);
    engine5.decide(ses, 'capture');
    const due = engine5.dueForExecution(ses);
    check('engine: due lists decided-never-started',
      due.length === 1 && due[0].fingerprint === fp);
    const beganFirst = engine5.beginExecution(fp);
    const beganSecond = engine5.beginExecution(fp);
    check('engine: concurrency guard blocks second begin; finish ok clears due',
      beganFirst && !beganSecond &&
      (engine5.finishExecution(fp, true), engine5.dueForExecution(ses).length === 0));
    engine5.decide(ses, 'capture');
    check('engine: completed run is not re-executed',
      engine5.dueForExecution(ses).length === 0);
    const engine6 = new TaskOfferEngine();
    engine6.noteCandidates(ses, [candidate(ses, 0, 2)]);
    engine6.decide(ses, 'capture');
    engine6.finishExecution(candidate(ses, 0, 2).fingerprint, false, 'timeout');
    const retryable = engine6.decide(ses, 'capture');
    check('engine: failed run explicitly re-requested (retry path)',
      retryable.acted && engine6.dueForExecution(ses).length === 1);
    engine6.markStale(candidate(ses, 0, 2).fingerprint, 'range gone');
    check('engine: stale is terminal (no re-offer, no revive, visible in status)',
      engine6.evaluateOffer(ses) === null && !engine6.decide(ses, 'capture').acted &&
      engine6.status(ses).some((entry) => entry.decision === 'stale'));
    check('engine: unknown fingerprint operations are safe no-ops',
      !engine6.beginExecution('deadbeef') &&
      (engine6.finishExecution('deadbeef', false), engine6.markStale('deadbeef', 'x'), true));
    const copy = engine6.get(candidate(ses, 0, 2).fingerprint);
    check('engine: get returns a copy',
      copy !== undefined && copy.fingerprint === candidate(ses, 0, 2).fingerprint);
    const engine7 = new TaskOfferEngine();
    engine7.noteCandidates(ses, [candidate(ses, 0, 2)]);
    engine7.decide(ses, 'capture');
    const listed = engine7.dueForExecution(ses);
    listed[0].decision = 'deferred';
    listed[0].seqFirst = 999;
    check('engine: dueForExecution returns copies (caller mutation cannot alter state)',
      engine7.dueForExecution(ses).length === 1 &&
      engine7.get(candidate(ses, 0, 2).fingerprint)?.decision === 'capture-requested' &&
      engine7.get(candidate(ses, 0, 2).fingerprint)?.seqFirst === 0);
  }

  // --- 3. Pure range resolution -------------------------------------------------
  check('range: valid bounds resolve',
    resolveTaskRange(6, 0, 2).ok && resolveTaskRange(6, 0, 6).ok);
  check('range: malformed/incomplete ranges rejected, never widened',
    !resolveTaskRange(6, 2, 2).ok && !resolveTaskRange(6, 4, 2).ok &&
    !resolveTaskRange(6, -1, 2).ok && !resolveTaskRange(6, 0, 7).ok &&
    !resolveTaskRange(-1, 0, 2).ok);

  // --- 4. Request validation ----------------------------------------------------
  check('validation: valid range parses',
    (() => { const parsed = parseUnderstandRange({ seqFirst: 0, seqLastExclusive: 4 }); return parsed.seqFirst === 0 && parsed.seqLastExclusive === 4; })());
  for (const [label, body] of [
    ['missing keys', {}],
    ['extra keys', { seqFirst: 0, seqLastExclusive: 2, sessionId: 'x' }],
    ['non-integer', { seqFirst: 0.5, seqLastExclusive: 2 }],
    ['negative', { seqFirst: -1, seqLastExclusive: 2 }],
    ['inverted', { seqFirst: 3, seqLastExclusive: 3 }],
    ['oversized', { seqFirst: 0, seqLastExclusive: 10001 }],
    ['non-object', [0, 2]],
  ] as Array<[string, unknown]>) {
    let threw = false;
    try {
      parseUnderstandRange(body);
    } catch {
      threw = true;
    }
    check(`validation: ${label} rejected`, threw);
  }

  // --- 5. Wired collector: commands end to end ----------------------------------
  {
    const c = new NativeSessionCollector();
    const ses = 'ses_cmd_flow';
    c.observeUserPrompt(ses, [{ type: 'text', text: 'Fix the login redirect bug, it must not regress.' }]);
    c.observeMessageRole(ses, 'msgA', 'assistant');
    c.observeTextPart(ses, { type: 'text', messageID: 'msgA', text: 'The fix is complete. Tests passed.' });
    c.closeExchange(ses);
    check('commands: cue close proposes a candidate',
      c.candidatesFor(ses).length === 1);

    const answer = c.observeUserPrompt(ses, [{ type: 'text', text: '/atlas capture' }]);
    check('commands: /atlas capture decides the pending candidate',
      answer.acted && answer.action === 'capture-requested');
    c.observeMessageRole(ses, 'msgCmd', 'assistant');
    c.observeTextPart(ses, { type: 'text', messageID: 'msgCmd', text: 'Noted, will review.' });
    c.closeExchange(ses);
    const built = c.buildIngestionPayload(ses);
    check('commands: raw capture preserves the command verbatim with ordering intact',
      built !== null &&
      JSON.stringify(built.payload.records.map((r) => r.author)) ===
      JSON.stringify(['human', 'agent', 'human', 'agent']) &&
      built.payload.records.some((r) => r.content === '/atlas capture'));
    check('commands: duplicate /atlas capture is a safe no-op',
      !c.observeUserPrompt(ses, [{ type: 'text', text: '/atlas capture' }]).acted);
    const revoke = c.observeUserPrompt(ses, [{ type: 'text', text: '/atlas no' }]);
    check('commands: /atlas no after capture revokes before execution starts',
      revoke.acted && revoke.action === 'deferred' && revoke.via === 'no' &&
      c.dueTaskExecutions(ses).length === 0);
    const reaffirm = c.observeUserPrompt(ses, [{ type: 'text', text: '/atlas capture' }]);
    check('commands: revoked choice can be re-decided explicitly',
      reaffirm.acted && reaffirm.action === 'capture-requested' &&
      c.dueTaskExecutions(ses).length === 1);

    const d = new NativeSessionCollector();
    const ds = 'ses_cmd_only_later';
    d.observeUserPrompt(ds, [{ type: 'text', text: 'Look into the redirect bug.' }]);
    d.observeMessageRole(ds, 'msgB', 'assistant');
    d.observeTextPart(ds, { type: 'text', messageID: 'msgB', text: 'Looking into it now.' });
    d.closeExchange(ds);
    d.observeUserPrompt(ds, [{ type: 'text', text: '/atlas done' }]);
    const only = d.observeUserPrompt(ds, [{ type: 'text', text: '/atlas ONLY' }]);
    check('commands: /atlas only (case-insensitive) marks handled',
      only.acted && only.action === 'handled-only' && d.dueTaskExecutions(ds).length === 0);
    const e = new NativeSessionCollector();
    const es = 'ses_cmd_later';
    e.observeUserPrompt(es, [{ type: 'text', text: 'Check the flow.' }]);
    e.observeMessageRole(es, 'msgC', 'assistant');
    e.observeTextPart(es, { type: 'text', messageID: 'msgC', text: 'The audit is complete.' });
    e.closeExchange(es);
    const later = e.observeUserPrompt(es, [{ type: 'text', text: '/atlas later' }]);
    check('commands: /atlas later defers without execution',
      later.acted && later.action === 'deferred' && e.dueTaskExecutions(es).length === 0);
    const status = e.observeUserPrompt(es, [{ type: 'text', text: '/atlas status' }]);
    check('commands: /atlas status reports metadata without acting',
      status.acted && status.action === 'status' && status.offers.length === 1 &&
      !JSON.stringify(status.offers).includes('Check the flow'));
    const recapture = e.observeUserPrompt(es, [{ type: 'text', text: '/atlas capture' }]);
    check('commands: deferred candidate re-decided explicitly',
      recapture.acted && recapture.action === 'capture-requested' &&
      e.dueTaskExecutions(es).length === 1);
  }

  // --- 5b. Explicit No, assessment binding, enriched status (Stage 3E) ---------
  {
    check('grammar: /atlas no parses; /atlas nobody and /atlas note do not',
      parseAtlasCommand('/atlas no')?.verb === 'no' &&
      parseAtlasCommand('/Atlas No  ')?.verb === 'no' &&
      parseAtlasCommand('/atlas nobody') === null &&
      parseAtlasCommand('/atlas note') === null);

    const engine = new TaskOfferEngine();
    const ses = 'ses_no_binding';
    const fp = candidateFingerprint(ses, 0, 2, 'completion-cue');
    engine.noteCandidates(ses, [{
      sessionId: ses, seqFirst: 0, seqLastExclusive: 2,
      signal: 'completion-cue', explicit: false, reportedOutcome: 'completed-like',
      fingerprint: fp, detail: '',
    }]);
    const no = engine.decide(ses, 'no');
    check('engine: explicit No declines via the deferred path with audit word',
      no.acted && no.action === 'deferred' && no.via === 'no' &&
      engine.dueForExecution(ses).length === 0);
    const later = engine.decide(ses, 'capture');
    check('engine: declined candidate re-decided explicitly afterwards',
      later.acted && later.action === 'capture-requested');
    check('engine: bindAssessment rejects unknown fingerprints and foreign sessions',
      !engine.bindAssessment('deadbeef', { sessionId: ses, fingerprint: 'f'.repeat(64), version: 3 }) &&
      !engine.bindAssessment(fp, { sessionId: 'ses_other', fingerprint: 'f'.repeat(64), version: 3 }));
    check('engine: bindAssessment records the exact assessment version',
      engine.bindAssessment(fp, { sessionId: ses, fingerprint: 'a'.repeat(64), version: 2 }) &&
      engine.status(ses)[0].decidedAssessment?.version === 2 &&
      engine.status(ses)[0].decidedAssessment?.fingerprint === 'a'.repeat(12));
  }

  // --- 5c. Wired decision↔assessment binding and enriched status ------------------
  {
    const c = new NativeSessionCollector();
    const ses = 'ses_wired_binding';
    c.observeUserPrompt(ses, [{ type: 'text', text: 'Fix the login redirect bug, it must not regress.' }]);
    c.observeMessageRole(ses, 'msgA', 'assistant');
    c.observeTextPart(ses, { type: 'text', messageID: 'msgA', text: 'The fix is complete. Tests passed.' });
    c.closeExchange(ses);
    const decided = c.observeUserPrompt(ses, [{ type: 'text', text: '/atlas capture' }]);
    check('wired: capture decision binds the current assessment version',
      decided.acted && decided.action === 'capture-requested' &&
      c.assessmentsFor(ses).length === 1);
    const status = c.observeUserPrompt(ses, [{ type: 'text', text: '/atlas status' }]);
    const view = status.acted && status.action === 'status' ? status.offers[0] : undefined;
    check('wired: status carries live assessment state plus the decided snapshot',
      view !== undefined && view.assessment !== null &&
      view.assessment.state === 'completion_candidate' &&
      view.decidedAssessment !== null && view.decidedAssessment.version === view.assessment.version);
    // Later real work (past the command exchanges) opens a fresh span.
    c.observeUserPrompt(ses, [{ type: 'text', text: 'Also verify the docs build.' }]);
    c.observeMessageRole(ses, 'msgD', 'assistant');
    c.observeTextPart(ses, { type: 'text', messageID: 'msgD', text: 'Docs build verified.' });
    c.closeExchange(ses);
    // Follow-up work reopens the assessment, but the decided range is frozen.
    // NOTE: no command may intervene here — the capture prompt itself opens
    // a control exchange, which (by the gap rule) starts a fresh span below.
    const r = new NativeSessionCollector();
    const rs = 'ses_wired_reopen';
    r.observeUserPrompt(rs, [{ type: 'text', text: 'Fix the login redirect bug.' }]);
    r.observeMessageRole(rs, 'msgR1', 'assistant');
    r.observeTextPart(rs, { type: 'text', messageID: 'msgR1', text: 'The fix is complete. Tests passed.' });
    r.closeExchange(rs);
    r.observeUserPrompt(rs, [{ type: 'text', text: 'Also check the timeout handling.' }]);
    r.observeMessageRole(rs, 'msgR2', 'assistant');
    r.observeTextPart(rs, { type: 'text', messageID: 'msgR2', text: 'Also tweaked the timeout.' });
    r.closeExchange(rs);
    const reopened = r.assessmentsFor(rs);
    check('wired: contiguous follow-up reopens as a continuation, original frozen',
      reopened.length === 2 && reopened[0].seqLastExclusive === 2 &&
      reopened[1].state === 'reopened' && reopened[1].seqFirst === 2);
    // A decided range stays frozen even when later work opens a fresh span
    // across the command-exchange gap.
    const due = c.dueTaskExecutions(ses);
    const live = c.assessmentsFor(ses);
    check('wired: decided execution range stays frozen across later spans',
      due.length === 1 && due[0].seqFirst === 0 && due[0].seqLastExclusive === 2 &&
      live.some((entry) => entry.state === 'in_progress' && entry.seqFirst === 6));
    const status2 = c.observeUserPrompt(ses, [{ type: 'text', text: '/atlas status' }]);
    const view2 = status2.acted && status2.action === 'status' ? status2.offers[0] : undefined;
    check('wired: status still shows the original decided snapshot after reopen',
      view2 !== undefined && view2.decidedAssessment !== null);
  }

  // --- 5d. Ignored offers and transient limits ---------------------------------------
  {
    const c = new NativeSessionCollector();
    const ses = 'ses_ignored_offer';
    c.observeUserPrompt(ses, [{ type: 'text', text: 'Fix the login redirect bug, it must not regress.' }]);
    c.observeMessageRole(ses, 'msgA', 'assistant');
    c.observeTextPart(ses, { type: 'text', messageID: 'msgA', text: 'The fix is complete. Tests passed.' });
    c.closeExchange(ses);
    check('wired: ignored offers never execute and never assume consent',
      c.dueTaskExecutions(ses).length === 0);
    const fresh = new TaskOfferEngine();
    check('wired: transient choice state starts empty every process (documented restart limit)',
      fresh.status(ses).length === 0 && fresh.dueForExecution(ses).length === 0);
  }

  // --- 6. Range route in-process (fake store, mock providers) --------------------
  await testRangeRoute();

  console.log(failures.length === 0
    ? `\nTASK OFFERS VALIDATION: ${passed} passed, 0 failed`
    : `\nTASK OFFERS VALIDATION: ${failures.length} FAILURE(S)`);
  if (failures.length > 0) process.exitCode = 1;
}

async function testRangeRoute(): Promise<void> {
  const { createApiServer } = await import('../src/api/httpServer');
  const { MockExtractionProvider } = await import('../src/infrastructure/llm/mockProvider');
  const { MockEmbeddingProvider } = await import('../src/infrastructure/llm/mockEmbeddingProvider');
  const { MockSessionUnderstandingProvider } = await import('../src/infrastructure/llm/mockSessionUnderstandingProvider');

  // Finalized session built through the real collector (6 records).
  const collector = new NativeSessionCollector();
  const ses = 'ses_range_route';
  collector.observeUserPrompt(ses, [{ type: 'text', text: 'Fix the login bug, it must not regress.' }]);
  collector.observeMessageRole(ses, 'msgA', 'assistant');
  collector.observeTextPart(ses, { type: 'text', messageID: 'msgA', text: 'The fix is complete. Tests passed.' });
  collector.closeExchange(ses);
  collector.observeUserPrompt(ses, [{ type: 'text', text: 'Also verify the docs build.' }]);
  collector.observeMessageRole(ses, 'msgB', 'assistant');
  collector.observeTextPart(ses, { type: 'text', messageID: 'msgB', text: 'Docs build verified.' });
  collector.closeExchange(ses);
  const payload = collector.buildIngestionPayload(ses);
  if (payload === null) throw new Error('fixture payload expected');
  const session: Session = payload.payload.session;
  const records: RawRecord[] = payload.payload.records;
  const sliceIds = new Set(records.filter((r) => r.sequence < 2).map((r) => r.id));

  let statusWrites = 0;
  let memoryWrites = 0;
  const store = {
    projects: { getById: async () => null },
    features: {},
    sessions: {
      getById: async (id: string) => (id === session.id ? session : null),
      setUnderstandingStatus: async () => { statusWrites += 1; },
    },
    rawRecords: { listBySession: async (id: string) => (id === session.id ? records : []) },
    memories: {
      searchLexical: async () => [],
      getByIds: async () => [],
      create: async () => { memoryWrites += 1; },
      saveWithDecision: async () => { memoryWrites += 1; },
    },
    relationships: { listForMemory: async () => ({ outgoing: [], incoming: [] }) },
    supersedence: {},
  } as unknown as MemoryAtlasStore;

  const app = createApiServer(
    store,
    new MockExtractionProvider(),
    { provider: new MockEmbeddingProvider(), repository: {} as never },
    new MockSessionUnderstandingProvider(),
  );
  const server = app.listen(0);
  await new Promise<void>((resolve) => server.once('listening', resolve));
  const address = server.address() as { port: number };
  const base = `http://127.0.0.1:${address.port}`;
  const post = (path: string, body: unknown) => fetch(`${base}${path}`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(body),
  });
  try {
    const ok = await post(`/api/sessions/${session.id}/understand-range`, { seqFirst: 0, seqLastExclusive: 2 });
    check('route: valid slice returns 200', ok.status === 200, `status=${ok.status}`);
    const body = (await ok.json()) as {
      range?: { seqFirst: number; seqLastExclusive: number; sessionRecordCount: number };
      topics?: Array<{ supportingRecordIds: string[] }>;
      status?: string;
    };
    check('route: range echo is explicit (no silent widening)',
      body.range?.seqFirst === 0 && body.range?.seqLastExclusive === 2 && body.range?.sessionRecordCount === 4);
    const cited = (body.topics ?? []).flatMap((topic) => topic.supportingRecordIds);
    check('route: every cited record belongs to the requested slice',
      cited.length > 0 && cited.every((id) => sliceIds.has(id)),
      `cited=${cited.length}`);
    check('route: understanding status untouched (no governance side effect)',
      statusWrites === 0 && memoryWrites === 0);

    const full = await post(`/api/sessions/${session.id}/understand-range`, { seqFirst: 0, seqLastExclusive: 4 });
    check('route: full-session slice works', full.status === 200);

    for (const [label, path, payloadBody, want] of [
      ['malformed uuid', '/api/sessions/not-a-uuid/understand-range', { seqFirst: 0, seqLastExclusive: 2 }, 400],
      ['missing keys', `/api/sessions/${session.id}/understand-range`, {}, 400],
      ['extra keys', `/api/sessions/${session.id}/understand-range`, { seqFirst: 0, seqLastExclusive: 2, sessionId: 'x' }, 400],
      ['inverted range', `/api/sessions/${session.id}/understand-range`, { seqFirst: 2, seqLastExclusive: 2 }, 400],
      ['negative bound', `/api/sessions/${session.id}/understand-range`, { seqFirst: -1, seqLastExclusive: 2 }, 400],
      ['unknown session', '/api/sessions/00000000-0000-4000-8000-000000000000/understand-range', { seqFirst: 0, seqLastExclusive: 2 }, 404],
      ['range beyond finalized', `/api/sessions/${session.id}/understand-range`, { seqFirst: 0, seqLastExclusive: 99 }, 400],
    ] as Array<[string, string, unknown, number]>) {
      const response = await post(path, payloadBody);
      check(`route: ${label} -> ${want}`, response.status === want, `status=${response.status}`);
    }
    const over = await post(`/api/sessions/${session.id}/understand-range`, { seqFirst: 0, seqLastExclusive: 99 });
    const overBody = (await over.json()) as { message?: string };
    check('route: over-range error names the finalized count (honest, explicit)',
      typeof overBody.message === 'string' && overBody.message.includes('4'));
  } finally {
    server.close();
  }
}

void main();
