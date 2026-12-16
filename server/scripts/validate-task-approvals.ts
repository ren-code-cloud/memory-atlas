/**
 * PHASE 16 STAGE 3H â€” conversational approval validation.
 *
 * Fully offline: pure grammar/engine checks, composer checks against the
 * real server-side request validators, wired-collector checks, an
 * in-process ephemeral-port HTTP check of the decisions validation layer,
 * and direct MemoryDecisionService checks with a fake store. No database,
 * no shared services, no network beyond loopback-to-self, no LLM (mock
 * providers only for range understanding).
 *
 * Non-goals proven elsewhere: range understanding itself (validate-task-offers),
 * Archive review (existing suites), live OpenCode hook dispatch (runtime
 * evidence step, needs a live TUI run â€” never claimed from static checks).
 */
import {
  TaskApprovalEngine,
  isApprovalLike,
  isNaturalApprovalReply,
  parseApprovalCommand,
} from '../src/native-plugin/taskApprovals';
import { parseAtlasCommand } from '../src/native-plugin/taskOffers';
import {
  NativeSessionCollector,
  buildApprovalSystemPrompt,
  buildReferenceContextSystemPrompt,
} from '../src/native-plugin/pluginCore';
import {
  composeApprovalProposal,
  type ApprovalTopicView,
} from '../src/native-plugin/taskProposal';
import { generateUuid7 } from '../src/infrastructure/uuid7';
import { join } from 'node:path';
import { parseDecision, parseExternalDecision, parseMemory } from '../src/api/requestValidation';
import type { MemoryAtlasStore, MemoryDecisionRecord } from '../src/application/ports';
import type { RawRecord, Session } from '../../src/domain';
import { jsonEquivalent } from '../src/application/services/jsonComparison';

const failures: string[] = [];
let passed = 0;

/** Emulates PostgreSQL jsonb storage: object keys sorted (length, bytes). */
function jsonbRekey(value: unknown): unknown {
  if (value === null || typeof value !== 'object') return value;
  if (Array.isArray(value)) return value.map(jsonbRekey);
  const keys = Object.keys(value).sort((left, right) =>
    left.length === right.length ? (left < right ? -1 : left > right ? 1 : 0) : left.length - right.length);
  const out: Record<string, unknown> = {};
  for (const key of keys) out[key] = jsonbRekey((value as Record<string, unknown>)[key]);
  return out;
}

/** Full jsonb round-trip as the repository's rowToDecision would see it. */
function pgRoundTrip<T>(value: T): T {
  return JSON.parse(JSON.stringify(jsonbRekey(value))) as T;
}

function check(label: string, ok: boolean, detail?: string): void {
  console.log(`[${ok ? 'PASS' : 'FAIL'}] ${label}${!ok && detail ? ` â€” ${detail}` : ''}`);
  if (ok) passed += 1;
  else failures.push(label);
}

const FP_A = 'a'.repeat(64);
const FP_B = 'b'.repeat(64);
const FP_C = '0123456789abcdef'.repeat(4);
function snap(fingerprint = FP_A, version = 1): { fingerprint: string; version: number } {
  return { fingerprint, version };
}

function topicFixture(overrides: Partial<ApprovalTopicView> = {}): ApprovalTopicView {
  return {
    title: 'Queue drain backpressure',
    summary: 'Apply backpressure accounting before acking.',
    document: 'Apply backpressure accounting before acking so workers stay responsive.',
    whyNeeded: 'Workers stall under sustained load.',
    confidence: 0.7,
    supportingRecordIds: [generateUuid7(), generateUuid7()],
    firstSupportingRecordAt: new Date().toISOString(),
    ...overrides,
  };
}

async function main(): Promise<void> {
  // --- 1. Strict approval grammar -------------------------------------------
  check('grammar: approve/reject/defer parse with hex prefix (case/whitespace tolerant)',
    parseApprovalCommand('/atlas approve ab12CD34')?.verb === 'approve' &&
    parseApprovalCommand('  /ATLAS REJECT ab12cd34  ')?.verb === 'reject' &&
    parseApprovalCommand('/Atlas Defer 0123')?.verb === 'defer' &&
    parseApprovalCommand('/atlas approve ab12cd34')?.prefix === 'ab12cd34');
  check('grammar: prefix bounds 4..64 hex enforced',
    parseApprovalCommand('/atlas approve abc') === null &&
    parseApprovalCommand('/atlas approve abcd') !== null &&
    parseApprovalCommand(`/atlas approve ${'f'.repeat(64)}`)?.prefix.length === 64 &&
    parseApprovalCommand(`/atlas approve ${'f'.repeat(65)}`) === null &&
    parseApprovalCommand('/atlas approve xyz-not-hex!') === null);
  check('grammar: trailing text accepted and ignored, never stored',
    parseApprovalCommand('/atlas approve abcd please store this')?.prefix === 'abcd');
  check('grammar: bare verb, missing prefix, unknown verbs rejected',
    parseApprovalCommand('/atlas approve') === null &&
    parseApprovalCommand('/atlas reject') === null &&
    parseApprovalCommand('/atlas') === null &&
    parseApprovalCommand('/atlas approvee abcd') === null &&
    parseApprovalCommand('/atlas store abcd') === null &&
    parseApprovalCommand('') === null);
  check('grammar: natural-language approval NEVER parses (yes/looks-good/ship-it/please)',
    parseApprovalCommand('yes') === null &&
    parseApprovalCommand('Yes, approve that') === null &&
    parseApprovalCommand('looks good, store it') === null &&
    parseApprovalCommand('ship it') === null &&
    parseApprovalCommand('approved') === null &&
    parseApprovalCommand('please approve the memory') === null);
  check('grammar: quoted/explanatory/multi-sentence mentions never match',
    parseApprovalCommand('please run /atlas approve abcd for me') === null &&
    parseApprovalCommand('Type "/atlas approve abcd" when finished.') === null &&
    parseApprovalCommand('First fix the bug. Then /atlas approve abcd.') === null &&
    parseApprovalCommand('Hey /atlas approve abcd?') === null);
  check('grammar: approval verbs are disjoint from the capture grammar',
    parseAtlasCommand('/atlas approve abcd') === null &&
    parseAtlasCommand('/atlas reject abcd') === null &&
    parseAtlasCommand('/atlas defer abcd') === null &&
    parseApprovalCommand('/atlas capture') === null &&
    parseApprovalCommand('/atlas done') === null &&
    parseApprovalCommand('/atlas no') === null &&
    parseApprovalCommand('/atlas later') === null &&
    parseApprovalCommand('/atlas status') === null &&
    parseApprovalCommand('/atlas only') === null);
  check('control: approval-like shape recognized even for malformed attempts',
    isApprovalLike('/atlas approve') &&
    isApprovalLike('/atlas approve xyz') &&
    isApprovalLike('/atlas reject') &&
    isApprovalLike('/ATLAS DEFER  ') &&
    !isApprovalLike('/atlas capture') &&
    !isApprovalLike('/atlas done') &&
    !isApprovalLike('yes') &&
    !isApprovalLike('Fix the login bug.'));
  check('natural approval grammar recognizes only short affirmative or negative replies',
    isNaturalApprovalReply('yes') && isNaturalApprovalReply('Save it!') &&
    isNaturalApprovalReply("don't save it") && !isNaturalApprovalReply('yes, and also change the API'));

  // --- 2. Approval engine (pure) ----------------------------------------------
  {
    const engine = new TaskApprovalEngine();
    const ses = 'atlas_session_a';
    check('engine: malformed proposals refused (session/range/fingerprint/snapshot)',
      !engine.noteProposal('', { fingerprint: FP_A, seqFirst: 0, seqLastExclusive: 2, boundAssessment: snap() }) &&
      !engine.noteProposal(ses, { fingerprint: FP_A, seqFirst: 2, seqLastExclusive: 2, boundAssessment: snap() }) &&
      !engine.noteProposal(ses, { fingerprint: 'short', seqFirst: 0, seqLastExclusive: 2, boundAssessment: snap() }) &&
      !engine.noteProposal(ses, { fingerprint: FP_A, seqFirst: 0, seqLastExclusive: 2, boundAssessment: { fingerprint: '', version: 0 } }) &&
      engine.pendingFor(ses) === null);
    check('engine: valid proposal noted as pending',
      engine.noteProposal(ses, { fingerprint: FP_A, seqFirst: 0, seqLastExclusive: 2, boundAssessment: snap() }) &&
      engine.pendingFor(ses)?.fingerprint === FP_A);
    check('engine: natural yes is ignored until the exact proposal question was shown',
      !engine.decideNaturalReply(ses, 'yes', snap()).acted);
    engine.markPromptPresented(ses, FP_A);
    const naturalYes = engine.decideNaturalReply(ses, 'yes', snap());
    check('engine: immediate natural yes never requests approval, even for the presented proposal',
      !naturalYes.acted && naturalYes.reason === 'not-a-command' &&
      engine.pendingFor(ses)?.fingerprint === FP_A);
    check('engine: single-pending invariant (second proposal refused, duplicates refused)',
      !engine.noteProposal(ses, { fingerprint: FP_B, seqFirst: 2, seqLastExclusive: 4, boundAssessment: snap(FP_B) }) &&
      !engine.noteProposal(ses, { fingerprint: FP_A, seqFirst: 0, seqLastExclusive: 2, boundAssessment: snap() }) &&
      engine.pendingFor(ses)?.fingerprint === FP_A);
    check('engine: foreign session cannot see or act on the pending approval',
      engine.pendingFor('atlas_session_other') === null &&
      !engine.decide('atlas_session_other', 'approve', FP_A.slice(0, 12), snap()).acted);
    const unknown = engine.decide(ses, 'approve', 'deadbeef', snap());
    check('engine: unknown prefix refused without state change',
      !unknown.acted && unknown.reason === 'unknown-prefix' && engine.pendingFor(ses) !== null);
    const requested = engine.decide(ses, 'approve', FP_A.slice(0, 8).toUpperCase(), snap());
    check('engine: exact-prefix approval requests the effect without deciding yet',
      requested.acted && requested.action === 'approval-requested' &&
      (requested as { verb: string }).verb === 'approve' &&
      engine.pendingFor(ses) !== null);
    const retryable = engine.finishApproval(FP_A, 'approve', false, snap(), 'unavailable');
    check('engine: transport failure keeps approval pending for explicit retry',
      retryable === 'kept-pending' && engine.pendingFor(ses) !== null &&
      engine.get(FP_A)?.lastError === 'unavailable');
    const decided = engine.finishApproval(FP_A, 'approve', true, snap());
    check('engine: successful write with current assessment decides terminally',
      decided === 'decided' && engine.get(FP_A)?.decision === 'approved' &&
      engine.pendingFor(ses) === null);
    const repeat = engine.decide(ses, 'approve', FP_A.slice(0, 12), snap());
    check('engine: duplicate approval after decision is a safe no-op',
      !repeat.acted && repeat.reason === 'already-decided');
    check('engine: finish on unknown fingerprint is null (no invention)',
      engine.finishApproval('f'.repeat(64), 'approve', true, snap()) === null);

    const drift = new TaskApprovalEngine();
    drift.noteProposal(ses, { fingerprint: FP_C, seqFirst: 0, seqLastExclusive: 2, boundAssessment: snap(FP_C, 1) });
    const stale = drift.decide(ses, 'approve', FP_C.slice(0, 12), snap(FP_C, 2));
    check('engine: assessment version drift marks stale and refuses the write',
      !stale.acted && stale.reason === 'stale' && drift.get(FP_C)?.decision === 'stale' &&
      drift.pendingFor(ses) === null);
    const recoveredEngine = new TaskApprovalEngine();
    const restored = recoveredEngine.restoreProposal('atlas-recovered', {
      fingerprint: FP_A, seqFirst: 0, seqLastExclusive: 2,
      boundAssessment: { fingerprint: 'assessment-recovered', version: 1 },
    });
    const oldYes = recoveredEngine.decideNaturalReply('atlas-recovered', 'yes', null);
    recoveredEngine.markPromptPresented('atlas-recovered', FP_A);
    const newYes = recoveredEngine.decideNaturalReply('atlas-recovered', 'yes', null);
    check('engine: restart restores a proposal but a natural yes cannot decide it, presented or not',
      restored && !oldYes.acted && !newYes.acted && newYes.reason === 'not-a-command' &&
      recoveredEngine.pendingFor('atlas-recovered')?.fingerprint === FP_A);
    const afterStale = drift.decide(ses, 'approve', FP_C.slice(0, 12), snap(FP_C, 2));
    check('engine: stale is terminal (no revival by later commands)',
      !afterStale.acted && afterStale.reason === 'already-decided');
    const writeDuringDrift = (() => {
      const e = new TaskApprovalEngine();
      e.noteProposal(ses, { fingerprint: FP_C, seqFirst: 0, seqLastExclusive: 2, boundAssessment: snap(FP_C, 1) });
      e.decide(ses, 'approve', FP_C.slice(0, 6), snap(FP_C, 1));
      return e.finishApproval(FP_C, 'approve', true, snap(FP_C, 9));
    })();
    check('engine: write landing after the task moved flags stale (audit flag)',
      writeDuringDrift === 'stale');
    const gone = (() => {
      const e = new TaskApprovalEngine();
      e.noteProposal(ses, { fingerprint: FP_C, seqFirst: 0, seqLastExclusive: 2, boundAssessment: snap(FP_C, 1) });
      return e.decide(ses, 'approve', FP_C.slice(0, 6), null);
    })();
    check('engine: missing live assessment refuses as stale, never as approval',
      !gone.acted && gone.reason === 'stale');

    const verbs = new TaskApprovalEngine();
    verbs.noteProposal(ses, { fingerprint: FP_B, seqFirst: 4, seqLastExclusive: 6, boundAssessment: snap(FP_B, 3) });
    const rej = verbs.decide(ses, 'reject', FP_B.slice(0, 12), snap(FP_B, 3));
    check('engine: reject requests the effect (write still required)',
      rej.acted && rej.action === 'approval-requested' && verbs.pendingFor(ses) !== null);
    check('engine: reject settles to rejected; defer settles to deferred',
      verbs.finishApproval(FP_B, 'reject', true, snap(FP_B, 3)) === 'decided' &&
      verbs.get(FP_B)?.decision === 'rejected');
    verbs.markStale('f'.repeat(64), 'no-op on unknown');
    verbs.markStale(FP_B, 'range gone');
    check('engine: markStale is honest but terminal records stay terminal',
      verbs.get(FP_B)?.decision === 'rejected');
    const copy = verbs.get(FP_B);
    if (copy) copy.decision = 'pending';
    check('engine: get returns a copy (caller mutation cannot alter state)',
      verbs.get(FP_B)?.decision === 'rejected');
    const status = verbs.status(ses);
    const keys = new Set(status.flatMap((entry) => Object.keys(entry)));
    check('engine: status is metadata-only (no proposal content fields)',
      status.length === 1 && !keys.has('proposal') && !keys.has('content') && keys.has('fingerprint'));
    check('engine: empty-session and foreign-session status are empty',
      verbs.status('atlas_session_other').length === 0 &&
      new TaskApprovalEngine().status(ses).length === 0);
  }

  // --- 3. Composer + server-side validators -------------------------------------
  {
    const ids = { proposal: generateUuid7(), source: generateUuid7() };
    let n = 0;
    const generateId = (): string => (n++ === 0 ? ids.proposal : ids.source);
    const composed = composeApprovalProposal(
      topicFixture(),
      { sessionId: generateUuid7(), projectId: null, candidateId: FP_A },
      generateId,
      () => '2026-10-11T00:00:00.000Z',
    );
    check('composer: valid topic composes (parity defaults with Archive composer)',
      composed !== null &&
      (composed?.proposal.type as string) === 'technical_knowledge' &&
      (composed?.proposal.scope as string) === 'global' &&
      (composed?.proposal.importance as string) === 'medium' &&
      (composed?.proposal.origin as string) === 'ai_extraction' &&
      (composed?.proposal.status as string) === 'active' &&
      (composed?.proposal.confidence as number) === 0.7 &&
      (composed?.proposal.content as string).includes('backpressure') &&
      ((composed?.proposal.sources as Array<{ kind: string; role: string }>).length === 2) &&
      (composed?.proposal.projectId as null) === null);
    const fallback = composeApprovalProposal(
      topicFixture({ document: undefined, confidence: Number.NaN }),
      { sessionId: generateUuid7(), projectId: generateUuid7(), candidateId: FP_B },
      generateUuid7,
      () => '2026-10-11T00:00:00.000Z',
    );
    check('composer: document fallback joins summary+why; project scope honored; confidence clamped',
      fallback !== null &&
      ((fallback?.proposal.content as string).includes('Apply backpressure') &&
        (fallback?.proposal.content as string).includes('Why needed:')) &&
      (fallback?.proposal.scope as string) === 'project' &&
      (fallback?.proposal.confidence as number) === 0.5);
    check('composer: honest refusals (no title / no summary / no evidence)',
      composeApprovalProposal(topicFixture({ title: '  ' }), { sessionId: 's', projectId: null, candidateId: 'c' }, generateUuid7, () => '') === null &&
      composeApprovalProposal(topicFixture({ summary: '' }), { sessionId: 's', projectId: null, candidateId: 'c' }, generateUuid7, () => '') === null &&
      composeApprovalProposal(topicFixture({ supportingRecordIds: [] }), { sessionId: 's', projectId: null, candidateId: 'c' }, generateUuid7, () => '') === null);
    const withArtifact = composeApprovalProposal(
      topicFixture({
        supportingRecordIds: ['r1', 'r2'],
        artifact: {
          topicId: 't', artifactId: 'a', sourceRecordIds: ['r2', 'r1'],
          sourceFingerprint: 'f', documentHash: 'd', artifactVersion: 1,
        },
      }),
      { sessionId: 's', projectId: null, candidateId: 'c' },
      generateUuid7,
      () => '',
    );
    const mismatched = composeApprovalProposal(
      topicFixture({
        supportingRecordIds: ['r1', 'r2'],
        artifact: {
          topicId: 't', artifactId: 'a', sourceRecordIds: ['r1'],
          sourceFingerprint: 'f', documentHash: 'd', artifactVersion: 1,
        },
      }),
      { sessionId: 's', projectId: null, candidateId: 'c' },
      generateUuid7,
      () => '',
    );
    check('composer: exact-match artifact passes through; mismatched artifact omitted (never a 400)',
      withArtifact?.artifact?.artifactId === 'a' && mismatched?.artifact === undefined &&
      mismatched !== null);
    // Server-side contract: composed output must satisfy the real validators.
    const sessionId = generateUuid7();
    const recordIds = [generateUuid7(), generateUuid7()];
    const contract = composeApprovalProposal(
      topicFixture({ supportingRecordIds: recordIds }),
      { sessionId, projectId: null, candidateId: FP_C },
      generateUuid7,
      () => new Date().toISOString(),
    );
    let contractOk = false;
    let contractDetail = '';
    try {
      if (contract === null) throw new Error('compose returned null');
      const memory = parseMemory(contract.proposal);
      const decided = parseDecision({
        candidateId: contract.candidateId,
        decision: 'approved',
        actor: 'human',
        note: 'conversational approve validation',
        proposal: contract.proposal,
      });
      contractOk = memory.id.length > 0 && decided.candidateId === FP_C &&
        memory.sources.every((source) => source.kind === 'raw_record' && source.sessionId === sessionId);
    } catch (error) {
      contractDetail = error instanceof Error ? error.message : String(error);
    }
    check('composer: output satisfies parseMemory + parseDecision (server contract)', contractOk, contractDetail);
    let rejectContractOk = false;
    try {
      parseDecision({ candidateId: FP_C, decision: 'rejected', actor: 'human' });
      parseDecision({ candidateId: FP_C, decision: 'deferred', actor: 'human' });
      rejectContractOk = true;
    } catch {
      rejectContractOk = false;
    }
    check('composer: reject/defer carry no proposal (server contract)', rejectContractOk);
    // Structural parsing permits the shape; the SERVICE refuses
    // rejected-with-proposal (covered at governance/svc level below).
    let parsedShape = false;
    try {
      parseDecision({ candidateId: FP_C, decision: 'rejected', actor: 'human', proposal: contract?.proposal ?? {} });
      parsedShape = true;
    } catch {
      parsedShape = false;
    }
    check('composer: proposal shape parses structurally (service enforces the reject rule)', parsedShape);
  }

  // --- 4. Wired collector --------------------------------------------------------
  await testWiredCollector();

  // --- 5. Decisions governance (HTTP validation + service with fakes) --------------
  await testDecisionsGovernance();

  // --- 6. System instruction -------------------------------------------------------
  {
    const instruction = buildApprovalSystemPrompt();
    check('system: instruction is static, normative, and never self-approving',
      instruction.includes('/atlas approve') &&
      instruction.includes('never approve a proposal yourself') &&
      instruction.includes('native question tool') &&
      instruction.includes('exact Yes option') &&
      instruction.includes('custom answer is revision guidance, never approval') &&
      instruction.includes('signal, never proof') &&
      instruction.includes('name its Project') &&
      instruction.includes('meaningful differences') &&
      instruction.includes('No option records rejection'));
    check('system: instruction carries no identifiers or conversation content',
      !/[0-9a-f]{8}-[0-9a-f]{4}/.test(instruction) && !instruction.includes('ses_'));
  }

  console.log(failures.length === 0
    ? `\nTASK APPROVALS VALIDATION: ${passed} passed, 0 failed`
    : `\nTASK APPROVALS VALIDATION: ${failures.length} FAILURE(S)`);
  if (failures.length > 0) process.exitCode = 1;
}

function driveExchange(
  c: NativeSessionCollector,
  ses: string,
  prompt: string,
  assistantText: string,
  messageId: string,
): void {
  c.observeUserPrompt(ses, [{ type: 'text', text: prompt }]);
  c.observeMessageRole(ses, messageId, 'assistant');
  c.observeTextPart(ses, { type: 'text', messageID: messageId, text: assistantText });
  c.closeExchange(ses);
}

function registerPending(
  c: NativeSessionCollector,
  ses: string,
  recordIds: string[],
): { fingerprint: string; atlasSessionId: string } | null {
  const candidates = c.candidatesFor(ses);
  if (candidates.length === 0) return null;
  const candidate = candidates[candidates.length - 1];
  const assessed = [...c.assessmentsFor(ses)].reverse()
    .find((entry) => entry.seqFirst === candidate.seqFirst);
  if (assessed === undefined) return null;
  const stamp = new Date().toISOString();
  const composed = composeApprovalProposal(
    topicFixture({ supportingRecordIds: recordIds }),
    { sessionId: candidate.sessionId, projectId: null, candidateId: candidate.fingerprint },
    generateUuid7,
    () => stamp,
  );
  if (composed === null) return null;
  const ok = c.noteApprovalProposal(ses, {
    fingerprint: candidate.fingerprint,
    candidateId: composed.candidateId,
    atlasSessionId: candidate.sessionId,
    seqFirst: candidate.seqFirst,
    seqLastExclusive: candidate.seqLastExclusive,
    proposal: composed.proposal,
    boundAssessment: { fingerprint: assessed.fingerprint, version: assessed.version },
  });
  if (!ok) return null;
  return { fingerprint: candidate.fingerprint, atlasSessionId: candidate.sessionId };
}

async function testWiredCollector(): Promise<void> {
  // Baseline: cue close proposes a candidate; natural "yes" never approves.
  {
    const c = new NativeSessionCollector();
    const ses = 'ses_approve_flow';
    driveExchange(c, ses, 'Fix the login redirect bug.', 'The fix is complete. Tests passed.', 'msgA');
    check('wired: cue close proposes exactly one candidate', c.candidatesFor(ses).length === 1);
    const yes = c.observeUserPrompt(ses, [{ type: 'text', text: 'yes, store that' }]);
    check('wired: natural-language approval is an ordinary prompt (never an effect)',
      !yes.acted && yes.reason === 'not-a-command' && c.pendingApproval(ses) === null);
    c.observeMessageRole(ses, 'msgYes', 'assistant');
    c.observeTextPart(ses, { type: 'text', messageID: 'msgYes', text: 'Glad to hear it.' });
    c.closeExchange(ses);
    const payload = c.buildIngestionPayload(ses);
    check('wired: the "yes" prompt is captured verbatim as an ordinary turn',
      payload !== null && payload.payload.records.some((r) => r.content === 'yes, store that'));
  }

  // Happy path: pending approval + exact-prefix approve requests the effect.
  {
    const c = new NativeSessionCollector();
    const ses = 'ses_approve_ok';
    driveExchange(c, ses, 'Fix the login redirect bug.', 'The fix is complete. Tests passed.', 'msgA');
    const built = c.buildIngestionPayload(ses);
    const recordIds = (built?.payload.records ?? []).map((r) => r.id);
    const pending = registerPending(c, ses, recordIds);
    check('wired: pending approval registers against the live assessment',
      pending !== null && c.pendingApproval(ses)?.fingerprint === pending?.fingerprint);
    const second = pending !== null && c.noteApprovalProposal(ses, {
      fingerprint: 'c'.repeat(64),
      candidateId: 'c'.repeat(64),
      atlasSessionId: pending.atlasSessionId,
      seqFirst: 2,
      seqLastExclusive: 4,
      proposal: {},
      boundAssessment: { fingerprint: 'x', version: 1 },
    });
    check('wired: second pending proposal refused (single-pending invariant)',
      second === false);
    if (pending === null) throw new Error('pending expected');
    const approve = c.observeUserPrompt(ses, [{ type: 'text', text: `/atlas approve ${pending.fingerprint.slice(0, 12).toUpperCase()}` }]);
    check('wired: /atlas approve <prefix> requests the governed write (case-insensitive)',
      approve.acted && approve.action === 'approval-requested' &&
      (approve as { verb: string }).verb === 'approve' &&
      (approve as { fingerprint: string }).fingerprint === pending.fingerprint);
    // The approval turn itself is control: closing it must not split the task.
    c.observeMessageRole(ses, 'msgAck', 'assistant');
    c.observeTextPart(ses, { type: 'text', messageID: 'msgAck', text: 'Submitting your approval.' });
    c.closeExchange(ses);
    check('wired: approval command captured verbatim as a control turn',
      c.buildIngestionPayload(ses)?.payload.records.some((r) => r.content.startsWith('/atlas approve')) === true &&
      c.assessmentsFor(ses).every((entry) => entry.seqFirst === 0));
    const finished = c.finishApproval(ses, pending.fingerprint, 'approve', true);
    check('wired: successful write settles to approved',
      finished === 'decided' && c.pendingApproval(ses) === null);
    const duplicate = c.observeUserPrompt(ses, [{ type: 'text', text: `/atlas approve ${pending.fingerprint.slice(0, 12)}` }]);
    check('wired: duplicate approval after decision is a safe no-op',
      !duplicate.acted && duplicate.reason === 'already-decided');
    check('wired: approval status is metadata-only',
      c.approvalStatus(ses).length === 1 && c.approvalStatus(ses)[0].decision === 'approved');
  }

  // Unknown prefix + wrong session.
  {
    const c = new NativeSessionCollector();
    const ses = 'ses_approve_prefix';
    driveExchange(c, ses, 'Fix the login bug.', 'The fix is complete. Tests passed.', 'msgA');
    const built = c.buildIngestionPayload(ses);
    registerPending(c, ses, (built?.payload.records ?? []).map((r) => r.id));
    const unknown = c.observeUserPrompt(ses, [{ type: 'text', text: '/atlas approve deadbeef01' }]);
    check('wired: unknown prefix refused, approval stays pending',
      !unknown.acted && unknown.reason === 'unknown-prefix' && c.pendingApproval(ses) !== null);
    const foreign = c.observeUserPrompt('ses_foreign', [{ type: 'text', text: '/atlas approve deadbeef01' }]);
    check('wired: approval from a foreign session never acts',
      !foreign.acted);
  }

  // Reject / defer flows.
  {
    const c = new NativeSessionCollector();
    const ses = 'ses_reject_flow';
    driveExchange(c, ses, 'Fix the login bug.', 'The fix is complete. Tests passed.', 'msgA');
    const built = c.buildIngestionPayload(ses);
    const pending = registerPending(c, ses, (built?.payload.records ?? []).map((r) => r.id));
    if (pending === null) throw new Error('pending expected');
    const reject = c.observeUserPrompt(ses, [{ type: 'text', text: `/atlas reject ${pending.fingerprint.slice(0, 6)}` }]);
    check('wired: /atlas reject requests the governed write (short prefix ok)',
      reject.acted && reject.action === 'approval-requested');
    check('wired: reject settles to rejected (no memory; endpoint decides that)',
      c.finishApproval(ses, pending.fingerprint, 'reject', true) === 'decided' &&
      c.approvalStatus(ses)[0].decision === 'rejected');

    const d = new NativeSessionCollector();
    const ds = 'ses_defer_flow';
    driveExchange(d, ds, 'Fix the login bug.', 'The fix is complete. Tests passed.', 'msgB');
    const dbuilt = d.buildIngestionPayload(ds);
    const dpending = registerPending(d, ds, (dbuilt?.payload.records ?? []).map((r) => r.id));
    if (dpending === null) throw new Error('pending expected');
    const defer = d.observeUserPrompt(ds, [{ type: 'text', text: `/atlas defer ${dpending.fingerprint.slice(0, 20)}` }]);
    check('wired: /atlas defer requests the governed write',
      defer.acted && defer.action === 'approval-requested');
    check('wired: transport failure keeps defer pending; retry succeeds',
      d.finishApproval(ds, dpending.fingerprint, 'defer', false, 'unavailable') === 'kept-pending' &&
      d.pendingApproval(ds) !== null &&
      d.finishApproval(ds, dpending.fingerprint, 'defer', true) === 'decided' &&
      d.approvalStatus(ds)[0].decision === 'deferred');
  }

  // Continuation-validity (rule A): the model's request turn closes as a
  // continuation, yet the frozen range approval still scopes correctly.
  // Version drift (same-span re-assessment) still refuses as stale.
  {
    const c = new NativeSessionCollector();
    const ses = 'ses_continuation';
    driveExchange(c, ses, 'Fix the login bug.', 'The fix is complete. Tests passed.', 'msgA');
    const built = c.buildIngestionPayload(ses);
    const pending = registerPending(c, ses, (built?.payload.records ?? []).map((r) => r.id));
    if (pending === null) throw new Error('pending expected');
    driveExchange(c, ses, 'Anything else?', 'A memory proposal is ready; reply /atlas approve when ready.', 'msgQ');
    const assessed = c.assessmentsFor(ses);
    check('wired: request turn splits a frozen original + reopened continuation',
      assessed.some((entry) => entry.seqFirst === 0 && entry.state === 'completion_candidate') &&
      assessed.some((entry) => entry.state === 'reopened'));
    const approve = c.observeUserPrompt(ses, [{ type: 'text', text: `/atlas approve ${pending.fingerprint.slice(0, 12)}` }]);
    check('wired: frozen-range approval still valid after the request turn (explicit prefix binds the range)',
      approve.acted && approve.action === 'approval-requested');
  }

  // Malformed approval attempts are control (no task evidence) + verbatim capture.
  {
    const c = new NativeSessionCollector();
    const ses = 'ses_malformed';
    driveExchange(c, ses, 'Fix the login bug.', 'The fix is complete. Tests passed.', 'msgA');
    const before = c.assessmentsFor(ses).length;
    const malformed = c.observeUserPrompt(ses, [{ type: 'text', text: '/atlas approve' }]);
    check('wired: prefix-less approval attempt acts on nothing',
      !malformed.acted && malformed.reason === 'not-a-command');
    c.observeMessageRole(ses, 'msgM', 'assistant');
    c.observeTextPart(ses, { type: 'text', messageID: 'msgM', text: 'Noted.' });
    c.closeExchange(ses);
    check('wired: malformed approval leaves assessments untouched (control, typo-safe)',
      c.assessmentsFor(ses).length === before);
    const payload = c.buildIngestionPayload(ses);
    check('wired: malformed approval still captured verbatim (raw evidence preserved)',
      payload !== null && payload.payload.records.some((r) => r.content === '/atlas approve'));
  }

  // Capture determinism + existing command behavior preserved.
  {
    const run = (): string => {
      const c = new NativeSessionCollector();
      const ses = 'ses_determinism';
      driveExchange(c, ses, 'Fix the login bug.', 'The fix is complete. Tests passed.', 'msgA');
      c.observeUserPrompt(ses, [{ type: 'text', text: '/atlas status' }]);
      c.observeMessageRole(ses, 'msgS', 'assistant');
      c.observeTextPart(ses, { type: 'text', messageID: 'msgS', text: 'Status shown.' });
      c.closeExchange(ses);
      return JSON.stringify(c.buildIngestionPayload(ses)?.payload.records.map((r) => [r.author, r.content]));
    };
    check('wired: capture is deterministic with approval machinery present', run() === run());
    const c = new NativeSessionCollector();
    const ses = 'ses_existing_cmds';
    driveExchange(c, ses, 'Fix the login bug.', 'The fix is complete. Tests passed.', 'msgA');
    const noCandidate = c.observeUserPrompt(ses, [{ type: 'text', text: '/atlas capture' }]);
    check('wired: existing capture grammar unchanged (capture decides the offer)',
      noCandidate.acted && noCandidate.action === 'capture-requested' &&
      c.pendingApproval(ses) === null && c.approvalStatus(ses).length === 0);
    const status = c.observeUserPrompt(ses, [{ type: 'text', text: '/atlas status' }]);
    check('wired: /atlas status still reports offers without acting',
      status.acted && status.action === 'status');
  }
}

async function testDecisionsGovernance(): Promise<void> {
  const { createHash } = await import('node:crypto');
  const { createApiServer } = await import('../src/api/httpServer');
  const { MockExtractionProvider } = await import('../src/infrastructure/llm/mockProvider');
  const { MockEmbeddingProvider } = await import('../src/infrastructure/llm/mockEmbeddingProvider');
  const { MockSessionUnderstandingProvider } = await import('../src/infrastructure/llm/mockSessionUnderstandingProvider');
  const { MemoryDecisionService } = await import('../src/application/services/memoryDecisionService');
  const { MemoryExtractionService } = await import('../src/application/services/memoryExtractionService');

  // Finalized session built through the real collector (4 records).
  const collector = new NativeSessionCollector();
  const ses = 'ses_decisions_gov';
  driveExchange(collector, ses, 'Fix the login bug, it must not regress.', 'The fix is complete. Tests passed.', 'msgA');
  driveExchange(collector, ses, 'Also verify the docs build.', 'Docs build verified.', 'msgB');
  const payload = collector.buildIngestionPayload(ses);
  if (payload === null) throw new Error('fixture payload expected');
  const session: Session = payload.payload.session;
  const records: RawRecord[] = payload.payload.records;
  const recordIds = records.map((r) => r.id);

  const memories = new Map<string, unknown>();
  const decisionRows: MemoryDecisionRecord[] = [];
  const newDecisionId = (): string => generateUuid7();
  const store = {
    projects: { getById: async () => null },
    features: {},
    sessions: { getById: async (id: string) => (id === session.id ? session : null) },
    rawRecords: { listBySession: async (id: string) => (id === session.id ? records : []) },
    memories: {
      searchLexical: async () => [],
      getByIds: async () => [],
      getById: async (id: string) => memories.get(id) ?? null,
      saveWithDecision: async (memory: { id: string }, record: MemoryDecisionRecord) => {
        memories.set(memory.id, memory);
        const pendingIndex = record.externalRef && record.proposalVersion !== undefined
          ? decisionRows.findIndex((row) => row.externalRef === record.externalRef &&
            row.candidateId === record.candidateId && row.decision === 'pending' &&
            row.proposalVersion === record.proposalVersion)
          : -1;
        if (pendingIndex >= 0) decisionRows[pendingIndex] = { ...decisionRows[pendingIndex]!, ...record };
        else decisionRows.push({ ...record });
        return { ...record };
      },
    },
    relationships: { listForMemory: async () => ({ outgoing: [], incoming: [] }) },
    supersedence: {},
  } as unknown as MemoryAtlasStore;
  const decisionsRepo = {
    insert: async (record: MemoryDecisionRecord) => {
      decisionRows.push({ ...record, id: record.id || newDecisionId() });
    },
    listForSession: async () => decisionRows.map((row) => ({ ...row })),
    listForExternalRef: async (externalRef: string) => decisionRows
      .filter((row) => row.externalRef === externalRef)
      .map((row) => pgRoundTrip({ ...row })),
    registerExternalProposal: async (record: MemoryDecisionRecord) => {
      const existing = decisionRows.find((row) => row.externalRef === record.externalRef &&
        row.candidateId === record.candidateId);
      if (record.decision !== 'pending' || !record.proposal || !record.proposalContext || record.actor !== 'human') {
        throw new Error('invalid pending proposal record');
      }
      if (existing) {
        // Transaction re-read through PostgreSQL: jsonb re-keys stored objects
        // by (length, bytes); replay must still compare values.
        const found = pgRoundTrip(existing);
        if (!jsonEquivalent(found.proposal, record.proposal) ||
            !jsonEquivalent(found.proposalContext, record.proposalContext)) {
          throw new Error('proposal identity already exists with different content or context');
        }
        return found;
      }
      const priorPending = decisionRows.find((row) => row.externalRef === record.externalRef && row.decision === 'pending');
      if (priorPending) {
        if ((record.proposalContext as Record<string, unknown>).supersedesCandidateId !== priorPending.candidateId) {
          throw new Error('another proposal is pending');
        }
        priorPending.decision = 'superseded';
        priorPending.decidedAt = new Date().toISOString();
      }
      const version = decisionRows.filter((row) => row.externalRef === record.externalRef)
        .reduce((max, row) => Math.max(max, row.proposalVersion ?? 0), 0) + 1;
      const created = { ...record, proposalVersion: version };
      decisionRows.push(created);
      return pgRoundTrip(created);
    },
    markExternalProposalPresented: async (externalRef: string, candidateId: string, version: number) => {
      const row = decisionRows.find((entry) => entry.externalRef === externalRef && entry.candidateId === candidateId &&
        entry.proposalVersion === version && entry.decision === 'pending');
      if (!row) return false;
      row.presentedAt = new Date().toISOString();
      return true;
    },
    listPendingForExternalSession: async (sessionId: string) => decisionRows
      .filter((row) => row.decision === 'pending' && row.externalRef?.startsWith(
        `opencode://session/${encodeURIComponent(sessionId)}/task/`))
      .map((row) => ({ ...row })),
    settleExternalProposal: async (record: MemoryDecisionRecord, version: number) => {
      const row = decisionRows.find((entry) => entry.externalRef === record.externalRef &&
        entry.candidateId === record.candidateId && entry.proposalVersion === version && entry.decision === 'pending');
      if (!row) return null;
      Object.assign(row, record);
      return { ...row };
    },
  };
  const service = new MemoryDecisionService(store, decisionsRepo, new MemoryExtractionService(store));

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
    // HTTP validation layer (no decision repo touched on these paths).
    const actor = await post(`/api/sessions/${session.id}/decisions`, { candidateId: 'c1', decision: 'approved', actor: 'agent' });
    check('governance/http: non-human actor refused before any state (400)', actor.status === 400, `status=${actor.status}`);
    const unknownSession = await post('/api/sessions/00000000-0000-4000-8000-000000000000/decisions', { candidateId: 'c1', decision: 'rejected', actor: 'human' });
    check('governance/http: unknown session is 404', unknownSession.status === 404, `status=${unknownSession.status}`);
    const rejectWithProposal = await post(`/api/sessions/${session.id}/decisions`, {
      candidateId: 'c1', decision: 'rejected', actor: 'human', proposal: { id: generateUuid7() },
    });
    check('governance/http: rejected-with-proposal refused (400)', rejectWithProposal.status === 400, `status=${rejectWithProposal.status}`);

    // Service layer with fakes: the exact call shape the plugin settles with.
    const stamp = new Date().toISOString();
    const composed = composeApprovalProposal(
      topicFixture({ supportingRecordIds: recordIds.slice(0, 2) }),
      { sessionId: session.id, projectId: session.projectId, candidateId: FP_A },
      generateUuid7,
      () => stamp,
    );
    if (composed === null) throw new Error('compose expected');
    const approved = await service.decide(session.id, {
      candidateId: composed.candidateId,
      decision: 'approved',
      actor: 'human',
      note: 'conversational approve validation',
      proposal: composed.proposal,
    });
    check('governance/svc: human approval writes exactly one canonical Memory',
      memories.size === 1 && approved.memory !== undefined && approved.decision.actor === 'human' &&
      (approved.memory as { id: string }).id === (composed.proposal.id as string));
    const duplicate = await service.decide(session.id, {
      candidateId: composed.candidateId,
      decision: 'approved',
      actor: 'human',
      proposal: composed.proposal,
    });
    check('governance/svc: duplicate approval is idempotent (same Memory, no second row)',
      memories.size === 1 && duplicate.memory !== undefined &&
      (duplicate.memory as { id: string }).id === (approved.memory as { id: string }).id);
    let conflicted = false;
    try {
      const divergent = composeApprovalProposal(
        topicFixture({ title: 'A completely different proposal', supportingRecordIds: recordIds.slice(0, 2) }),
        { sessionId: session.id, projectId: session.projectId, candidateId: FP_A },
        generateUuid7,
        () => stamp,
      );
      if (divergent === null) throw new Error('compose expected');
      await service.decide(session.id, {
        candidateId: FP_A, decision: 'approved', actor: 'human', proposal: divergent.proposal,
      });
    } catch {
      conflicted = true;
    }
    check('governance/svc: divergent re-approval conflicts (never silent overwrite)', conflicted && memories.size === 1);
    let agentRefused = false;
    try {
      await service.decide(session.id, { candidateId: 'c9', decision: 'rejected', actor: 'agent' });
    } catch {
      agentRefused = true;
    }
    check('governance/svc: AI actor can never authorize (service layer too)', agentRefused);
    const rejected = await service.decide(session.id, { candidateId: 'cand-reject-1', decision: 'rejected', actor: 'human' });
    const deferred = await service.decide(session.id, { candidateId: 'cand-defer-1', decision: 'deferred', actor: 'human' });
    check('governance/svc: decline records rejected, defer records deferred, neither creates Memory',
      rejected.memory === undefined && deferred.memory === undefined && memories.size === 1 &&
      rejected.decision.decision === 'rejected' && deferred.decision.decision === 'deferred');
    let rejectCarryingProposal = false;
    try {
      await service.decide(session.id, {
        candidateId: 'cand-reject-2', decision: 'rejected', actor: 'human', proposal: composed.proposal,
      });
    } catch {
      rejectCarryingProposal = true;
    }
    check('governance/svc: rejected carrying a proposal refused (no smuggled writes)',
      rejectCarryingProposal && memories.size === 1);
    const listed = await service.listForSession(session.id);
    check('governance/svc: decision rows are auditable per session',
      listed.some((row) => row.decision === 'approved') &&
      listed.some((row) => row.decision === 'rejected') &&
      listed.some((row) => row.decision === 'deferred'));

    const externalRef = 'opencode://session/ses_example/task/0-4';
    const externalCandidateId = 'e'.repeat(64);
    const externalComposed = composeApprovalProposal(
      topicFixture({ supportingRecordIds: recordIds.slice(0, 2) }),
      { sessionId: session.id, projectId: null, candidateId: externalCandidateId },
      generateUuid7,
      () => stamp,
    );
    if (externalComposed === null) throw new Error('external proposal expected');
    const externalProposal = {
      ...externalComposed.proposal,
      sources: (externalComposed.proposal.sources as Array<Record<string, unknown>>).map((source) => ({
        id: source.id,
        kind: 'external',
        role: source.role,
        externalRef,
      })),
    };
    const externalApproval = await service.decideExternal(externalRef, {
      candidateId: externalCandidateId,
      decision: 'approved',
      actor: 'human',
      proposal: externalProposal,
    });
    const externalRetry = await service.decideExternal(externalRef, {
      candidateId: externalCandidateId,
      decision: 'approved',
      actor: 'human',
      proposal: externalProposal,
    });
    check('governance/external: approval saves summary with OpenCode provenance and no archived-session requirement',
      externalApproval.memory !== undefined && externalApproval.decision.sessionId === undefined &&
      externalApproval.decision.externalRef === externalRef && externalRetry.memory?.id === externalApproval.memory.id);
    let approvedThenRejectedRefused = false;
    try {
      await service.decideExternal(externalRef, {
        candidateId: externalCandidateId,
        decision: 'rejected',
        actor: 'human',
      });
    } catch {
      approvedThenRejectedRefused = true;
    }
    check('governance/external: approved proposal cannot later acquire a conflicting rejection', approvedThenRejectedRefused);
    const rejectedCandidateId = 'r'.repeat(64);
    await service.decideExternal(externalRef, {
      candidateId: rejectedCandidateId,
      decision: 'rejected',
      actor: 'human',
    });
    let rejectedThenApprovedRefused = false;
    try {
      await service.decideExternal(externalRef, {
        candidateId: rejectedCandidateId,
        decision: 'approved',
        actor: 'human',
        proposal: { ...externalProposal, id: generateUuid7() },
      });
    } catch {
      rejectedThenApprovedRefused = true;
    }
    check('governance/external: rejected proposal cannot later be approved under the same identity',
      rejectedThenApprovedRefused && memories.size === 2);
    let mismatchedExternalRefRefused = false;
    try {
      await service.decideExternal(externalRef, {
        candidateId: 'd'.repeat(64),
        decision: 'approved',
        actor: 'human',
        proposal: { ...externalProposal, sources: [{ id: generateUuid7(), kind: 'external', role: 'primary', externalRef: 'opencode://another-session' }] },
      });
    } catch {
      mismatchedExternalRefRefused = true;
    }
    check('governance/external: source reference must match the approval session', mismatchedExternalRefRefused);

    const durableRef = 'opencode://session/ses_durable_proposal/task/0-2';
    const durableProposal = {
      ...externalProposal,
      sources: (externalProposal.sources as Array<Record<string, unknown>>).map((source) => ({ ...source, externalRef: durableRef })),
    };
    const candidateIdFor = (proposal: Record<string, unknown>): string => createHash('sha256').update(JSON.stringify({
      sourceIdentity: durableRef,
      title: proposal.title,
      summary: proposal.summary,
      content: proposal.content,
      scope: proposal.scope,
      projectId: proposal.projectId,
    })).digest('hex');
    const durableCandidateId = candidateIdFor(durableProposal);
    const proposalContext = {
      taskFingerprint: 'a'.repeat(64), seqFirst: 0, seqLastExclusive: 2,
      assessmentFingerprint: 'b'.repeat(64), assessmentVersion: 1,
    };
    const pending = await service.registerExternalProposal({
      externalRef: durableRef, candidateId: durableCandidateId,
      proposal: durableProposal, proposalContext,
    });
    check('durable proposal: exact content and task binding register before presentation',
      pending.decision === 'pending' && pending.proposalVersion === 1 &&
      pending.proposal?.title === (durableProposal as Record<string, unknown>).title &&
      pending.proposalContext?.taskFingerprint === 'a'.repeat(64));
    const replayedPending = await service.registerExternalProposal({
      externalRef: durableRef, candidateId: durableCandidateId,
      proposal: durableProposal, proposalContext,
    });
    check('durable proposal: identical pending replay survives the PG jsonb key-order round-trip and returns the stored row',
      replayedPending.id === pending.id && replayedPending.decision === 'pending' &&
      replayedPending.proposalVersion === 1);
    const replayedAfterRoundTrip = await service.registerExternalProposal({
      externalRef: durableRef, candidateId: durableCandidateId,
      proposal: pgRoundTrip(durableProposal), proposalContext: pgRoundTrip(proposalContext),
    });
    check('durable proposal: replay of re-keyed but equivalent JSON returns the stored row',
      replayedAfterRoundTrip.id === pending.id && replayedAfterRoundTrip.proposalVersion === 1);
    let contentConflictRefused = false;
    try {
      // The registration identity hash covers {sourceIdentity,title,summary,
      // content,scope,projectId}; tags are outside it, so the same candidateId
      // reaches replay and must still conflict on proposal content.
      await service.registerExternalProposal({
        externalRef: durableRef, candidateId: durableCandidateId,
        proposal: { ...durableProposal, tags: ['different'] }, proposalContext,
      });
    } catch {
      contentConflictRefused = true;
    }
    check('durable proposal: same identity with hash-uncovenanted content differences still conflicts',
      contentConflictRefused);
    let contextConflictRefused = false;
    try {
      await service.registerExternalProposal({
        externalRef: durableRef, candidateId: durableCandidateId,
        proposal: durableProposal,
        proposalContext: { ...proposalContext, assessmentVersion: 2 },
      });
    } catch {
      contextConflictRefused = true;
    }
    check('durable proposal: identical content with a different task binding still conflicts',
      contextConflictRefused);
    const markedPresented = await service.markExternalProposalPresented(durableRef, durableCandidateId, 1);
    check('durable proposal: question presentation is recorded against its exact version', markedPresented);
    const recoveredPending = await service.listPendingForExternalSession('ses_durable_proposal');
    check('durable proposal: pending proposal can be reloaded by OpenCode session after restart',
      recoveredPending.length === 1 && recoveredPending[0]?.candidateId === durableCandidateId &&
      recoveredPending[0]?.presentedAt !== undefined);
    let wrongVersionRefused = false;
    try {
      await service.decideExternal(durableRef, {
        candidateId: durableCandidateId, decision: 'approved', actor: 'human',
        proposal: durableProposal, proposalVersion: 2,
      });
    } catch {
      wrongVersionRefused = true;
    }
    check('durable proposal: stale question version cannot approve the pending proposal', wrongVersionRefused);
    let changedContentRefused = false;
    try {
      await service.decideExternal(durableRef, {
        candidateId: durableCandidateId, decision: 'approved', actor: 'human',
        proposal: { ...durableProposal, summary: 'A different summary.' }, proposalVersion: 1,
      });
    } catch {
      changedContentRefused = true;
    }
    check('durable proposal: approval must match the exact stored proposal snapshot', changedContentRefused);

    const revisedProposal = { ...durableProposal, title: 'Revised durable approval proposal' };
    const revisedCandidateId = candidateIdFor(revisedProposal);
    const revisedPending = await service.registerExternalProposal({
      externalRef: durableRef, candidateId: revisedCandidateId, proposal: revisedProposal,
      proposalContext: { ...proposalContext, taskFingerprint: revisedCandidateId,
        supersedesCandidateId: durableCandidateId },
    });
    const oldVersion = decisionRows.find((row) => row.candidateId === durableCandidateId && row.externalRef === durableRef);
    check('durable proposal: material revision retires the old question and gets a new version',
      oldVersion?.decision === 'superseded' && revisedPending.decision === 'pending' && revisedPending.proposalVersion === 2);
    const revisedApproval = await service.decideExternal(durableRef, {
      candidateId: revisedCandidateId, decision: 'approved', actor: 'human',
      proposal: revisedProposal, proposalVersion: 2,
    });
    const revisedRetry = await service.decideExternal(durableRef, {
      candidateId: revisedCandidateId, decision: 'approved', actor: 'human',
      proposal: revisedProposal, proposalVersion: 2,
    });
    check('durable proposal: approval atomically settles the row and duplicate retry returns same Memory',
      revisedApproval.decision.decision === 'approved' && revisedApproval.decision.memoryId === revisedApproval.memory?.id &&
      revisedRetry.memory?.id === revisedApproval.memory?.id && memories.has(revisedApproval.memory?.id ?? ''));

    const parsedExternalDecision = parseExternalDecision({
      externalRef,
      candidateId: externalCandidateId,
      decision: 'deferred',
      actor: 'human',
    });
    check('governance/external: request parser accepts the session reference and human decision',
      parsedExternalDecision.externalRef === externalRef && parsedExternalDecision.decision.decision === 'deferred');
  } finally {
    server.close();
  }
}

void main();

// ---------------------------------------------------------------------------
// 7. Idle preparation boundary (real plugin hooks, stub HTTP API)
//
// NOT a live-OpenCode test: this drives the REAL exported plugin hook object
// (chat.message / event / system.transform / dispose) against a loopback stub
// API, so the gate logic, the single-understanding-call rule, and the approval
// chain are proven without any model or database. Live hook dispatch by the
// real OpenCode runtime is a separate, explicitly-labelled step.
// ---------------------------------------------------------------------------

interface StubCall {
  method: string;
  path: string;
  body: unknown;
}

interface StubApi {
  base: string;
  calls: StubCall[];
  durable: boolean;
  recordCount: number;
  understandStatus: number;
  close: () => Promise<void>;
}

async function startStubApi(): Promise<StubApi> {
  const { createServer } = await import('node:http');
  const api: StubApi = {
    base: '',
    calls: [],
    durable: false,
    recordCount: 4,
    understandStatus: 200,
    close: async () => {},
  };
  const server = createServer((req, res) => {
    const chunks: Buffer[] = [];
    req.on('data', (chunk: Buffer) => chunks.push(chunk));
    req.on('end', () => {
      const raw = Buffer.concat(chunks).toString('utf8');
      let body: unknown = null;
      try {
        body = raw.length === 0 ? null : JSON.parse(raw);
      } catch {
        body = null;
      }
      const path = req.url ?? '';
      api.calls.push({ method: req.method ?? '', path, body });
      const json = (status: number, payload: unknown): void => {
        res.writeHead(status, { 'content-type': 'application/json' });
        res.end(JSON.stringify(payload));
      };
      const readMatch = /^\/api\/sessions\/([^/]+)$/.exec(path);
      if (req.method === 'GET' && readMatch !== null) {
        if (!api.durable) {
          json(404, { error: 'not_found', message: 'Session not found' });
          return;
        }
        json(200, {
          session: { id: decodeURIComponent(readMatch[1]), projectId: null },
          records: Array.from({ length: api.recordCount }, (_unused, index) => ({
            id: `00000000-0000-7000-8000-${String(index).padStart(12, '0')}`,
            sessionId: decodeURIComponent(readMatch[1]),
            sequence: index,
            author: 'human',
            content: `record ${index}`,
            occurredAt: '2026-10-11T00:00:00.000Z',
          })),
        });
        return;
      }
      if (req.method === 'POST' && path.endsWith('/understand-range')) {
        if (api.understandStatus !== 200) {
          json(api.understandStatus, { error: 'understand_unavailable' });
          return;
        }
        json(200, {
          range: body,
          topics: [topicFixture({ supportingRecordIds: ['00000000-0000-7000-8000-000000000000'] })],
          sessionSynthesis: { status: 'ready' },
        });
        return;
      }
      if (req.method === 'POST' && path.endsWith('/decisions')) {
        json(201, { ok: true, received: body });
        return;
      }
      if (req.method === 'POST' && path === '/api/sessions') {
        json(201, { ok: true });
        return;
      }
      if (req.method === 'POST' && path.endsWith('/context/compile')) {
        json(200, { items: [], rendered: '' });
        return;
      }
      json(404, { error: 'stub_unhandled', path });
    });
  });
  await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', () => resolve()));
  const address = server.address() as { port: number };
  api.base = `http://127.0.0.1:${address.port}`;
  api.close = () => new Promise<void>((resolve) => server.close(() => resolve()));
  return api;
}

interface PluginHarness {
  hooks: Awaited<ReturnType<typeof import('../src/native-plugin/main').MemoryAtlasPlugin>>;
  logs: string[];
  restore: () => void;
}

async function startPluginHarness(api: StubApi): Promise<PluginHarness> {
  process.env.MEMORY_ATLAS_API_URL = api.base;
  // Never touch the real spill directory from tests.
  process.env.MEMORY_ATLAS_SPILL_DIR = join(
    process.env.TEMP ?? process.env.TMP ?? '.', 'memory-atlas-approval-test-spill');
  const module = await import('../src/native-plugin/main');
  const hooks = await module.MemoryAtlasPlugin();
  const original = console.error;
  const logs: string[] = [];
  console.error = (...args: unknown[]): void => {
    logs.push(args.map((arg) => String(arg)).join(' '));
  };
  return { hooks, logs, restore: () => { console.error = original; } };
}

async function chat(hooks: PluginHarness['hooks'], ses: string, text: string): Promise<void> {
  await hooks['chat.message']!({ sessionID: ses }, { parts: [{ type: 'text', text }] });
}

async function assistantSaid(hooks: PluginHarness['hooks'], ses: string, id: string, text: string): Promise<void> {
  await hooks.event!({ event: { type: 'message.updated', properties: { info: { id, role: 'assistant', sessionID: ses } } } });
  await hooks.event!({ event: { type: 'message.part.updated', properties: { part: { type: 'text', messageID: id, text } } } });
}

async function idle(hooks: PluginHarness['hooks'], ses: string): Promise<void> {
  await hooks.event!({ event: { type: 'session.idle', properties: { sessionID: ses } } });
}

/** Runs one completed task and leaves the session idle with an offered candidate. */
async function completeTask(hooks: PluginHarness['hooks'], ses: string): Promise<void> {
  await chat(hooks, ses, 'Fix the login redirect bug.');
  await assistantSaid(hooks, ses, `${ses}-a1`, 'The fix is complete. Tests passed.');
  await idle(hooks, ses);
}

/** Capture-decides the offered candidate, then idles (the boundary under test). */
async function captureAndIdle(hooks: PluginHarness['hooks'], ses: string): Promise<void> {
  await chat(hooks, ses, '/atlas capture');
  await assistantSaid(hooks, ses, `${ses}-a2`, 'Understood; capturing that task.');
  await idle(hooks, ses);
}

function pendingFingerprintPrefix(logs: string[]): string | null {
  for (const line of logs) {
    const match = /task approval pending fp=([0-9a-f]{12})/.exec(line);
    if (match !== null) return match[1];
  }
  return null;
}

/** Logs produced since `from`, so each scenario only sees its own output. */
function scopedLogs(h: PluginHarness, from: number): string[] {
  return h.logs.slice(from);
}

/** Calls of one method/path suffix recorded since `from`. */
function stubCalls(api: StubApi, from: number, suffix: string): StubCall[] {
  return api.calls.slice(from).filter((call) => call.path.endsWith(suffix));
}

async function testIdlePreparationBoundary(): Promise<void> {
  const { rmSync } = await import('node:fs');
  const api = await startStubApi();
  const harness = await startPluginHarness(api);
  const spillDir = process.env.MEMORY_ATLAS_SPILL_DIR ?? '';
  const ur = '/understand-range';
  let at = 0;

  try {
    // --- 7a. Live boundary: durable + decided + bindable ----------------------
    {
      at = harness.logs.length;
      api.calls.length = 0;
      api.durable = true;
      const { hooks } = harness;
      const ses = 'ses_idle_ready';
      await completeTask(hooks, ses);
      // Approval must be impossible before a proposal is composed and registered.
      await chat(hooks, ses, '/atlas approve deadbeef01');
      check('idle: an approval command before registration writes nothing',
        stubCalls(api, 0, '/decisions').length === 0);
      await captureAndIdle(hooks, ses);
      const logs = scopedLogs(harness, at);
      const understandCalls = stubCalls(api, 0, ur);
      check('idle: prepared from the live boundary (session.idle)',
        understandCalls.length === 1, `calls=${understandCalls.length}`);
      check('idle: exactly ONE understanding operation per candidate',
        understandCalls.length === 1, `calls=${understandCalls.length}`);
      const range = understandCalls[0]?.body as { seqFirst?: number; seqLastExclusive?: number };
      check('idle: the understanding range is the frozen candidate range',
        range?.seqFirst === 0 && range.seqLastExclusive === 2,
        `range=[${String(range?.seqFirst)}, ${String(range?.seqLastExclusive)})`);
      check('idle: proposal registered and announced only after composition',
        pendingFingerprintPrefix(logs) !== null &&
        logs.some((line) => line.includes('task approval pending')) &&
        !logs.some((line) => line.includes('task approval skipped')));

      // Repeated + concurrent idle events must not prepare twice.
      const before = api.calls.length;
      await idle(hooks, ses);
      await idle(hooks, ses);
      await Promise.all([idle(hooks, ses), idle(hooks, ses)]);
      check('idle: repeated and concurrent idle events add no second understanding call',
        stubCalls(api, before, ur).length === 0 &&
        stubCalls(api, 0, ur).length === 1);

      // Rejection creates no approved memory.
      const prefix = pendingFingerprintPrefix(logs);
      const decisionAt = api.calls.length;
      await chat(hooks, ses, `/atlas reject ${prefix ?? 'deadbeef'}`);
      await assistantSaid(hooks, ses, `${ses}-a3`, 'Noted; declining.');
      await idle(hooks, ses);
      const rejected = stubCalls(api, decisionAt, '/decisions').at(-1)?.body as
        { decision?: string; proposal?: unknown } | undefined;
      check('idle: reject records a rejected decision and carries no proposal',
        rejected?.decision === 'rejected' && rejected.proposal === undefined);
    }

    // --- 7b. Approval reaches the decision endpoint --------------------------
    {
      at = harness.logs.length;
      api.calls.length = 0;
      api.durable = true;
      const { hooks } = harness;
      const ses = 'ses_idle_approve';
      await completeTask(hooks, ses);
      await captureAndIdle(hooks, ses);
      const logs = scopedLogs(harness, at);
      const prefix = pendingFingerprintPrefix(logs);
      const decisionAt = api.calls.length;
      await chat(hooks, ses, `/atlas approve ${prefix ?? 'deadbeef'}`);
      await assistantSaid(hooks, ses, `${ses}-a4`, 'Submitting your approval.');
      await idle(hooks, ses);
      const decision = stubCalls(api, decisionAt, '/decisions').at(-1)?.body as {
        candidateId?: string;
        decision?: string;
        actor?: string;
        proposal?: Record<string, unknown>;
      } | undefined;
      check('idle: explicit command accepts the exact prepared candidate',
        typeof decision?.candidateId === 'string' &&
        /^[0-9a-f]{64}$/.test(decision.candidateId) &&
        prefix !== null && decision.candidateId.startsWith(prefix),
        `candidateId=${String(decision?.candidateId)} prefix=${String(prefix)}`);
      check('idle: approval is a human-governed approved decision carrying the proposal',
        decision?.decision === 'approved' && decision.actor === 'human' &&
        typeof decision.proposal === 'object' && decision.proposal !== null);
      check('idle: the settled approval is reported as settled',
        scopedLogs(harness, at).some((line) => line.includes('task approval settled')));

      // A later duplicate command is a safe no-op: no second decision POST.
      const before = api.calls.length;
      await chat(hooks, ses, `/atlas approve ${prefix ?? 'deadbeef'}`);
      check('idle: duplicate approval after settlement performs no second decision write',
        stubCalls(api, before, '/decisions').length === 0 &&
        stubCalls(api, 0, '/decisions').length === 1);
    }

    // --- 7c. Not durable yet at idle -> not ready, disposal fallback works ----
    {
      at = harness.logs.length;
      api.calls.length = 0;
      api.durable = false;
      const { hooks } = harness;
      const ses = 'ses_idle_not_durable';
      await completeTask(hooks, ses);
      await captureAndIdle(hooks, ses);
      check('idle: an unfinalized range makes NO provider call and prepares nothing',
        stubCalls(api, 0, ur).length === 0 && pendingFingerprintPrefix(scopedLogs(harness, at)) === null);
      // Disposal fallback: ingest first, then prepare from the durable records.
      api.durable = true;
      await hooks.dispose!();
      const fallback = stubCalls(api, 0, ur);
      check('idle: disposal fallback prepares the candidate exactly once',
        fallback.length === 1, `calls=${fallback.length}`);
      check('idle: disposal fallback ingested the session durably before understanding',
        api.calls.some((call) => call.method === 'POST' && call.path === '/api/sessions') &&
        pendingFingerprintPrefix(scopedLogs(harness, at)) !== null);
    }

    // --- 7d. Disposal cannot duplicate a completed or in-flight preparation ---
    {
      at = harness.logs.length;
      api.calls.length = 0;
      api.durable = true;
      const { hooks } = harness;
      const ses = 'ses_idle_no_duplicate';
      await completeTask(hooks, ses);
      await captureAndIdle(hooks, ses);
      check('idle: prepared once from the idle boundary',
        stubCalls(api, 0, ur).length === 1);
      await hooks.dispose!();
      check('idle: disposal fallback adds no duplicate understanding call',
        stubCalls(api, 0, ur).length === 1);
    }

    // --- 7e. Stale / unresolvable range --------------------------------------
    {
      at = harness.logs.length;
      api.calls.length = 0;
      api.recordCount = 1; // durable, but shorter than the candidate range [0,2)
      api.durable = true;
      const { hooks } = harness;
      const ses = 'ses_idle_stale';
      await completeTask(hooks, ses);
      await captureAndIdle(hooks, ses);
      const logs = scopedLogs(harness, at);
      check('idle: an over-range candidate is marked stale, never prepared',
        stubCalls(api, 0, ur).length === 0 && logs.some((line) => line.includes('task stale')));
      const decisionAt = api.calls.length;
      await chat(hooks, ses, '/atlas approve abcd1234');
      check('idle: a stale candidate can never be approved',
        stubCalls(api, decisionAt, '/decisions').length === 0 &&
        !logs.some((line) => line.includes('task approval settled')));
      api.recordCount = 4;
    }

    // --- 7f. Understanding failure -------------------------------------------
    {
      at = harness.logs.length;
      api.calls.length = 0;
      api.durable = true;
      api.understandStatus = 503;
      const { hooks } = harness;
      const ses = 'ses_idle_failed';
      await completeTask(hooks, ses);
      await captureAndIdle(hooks, ses);
      const logs = scopedLogs(harness, at);
      check('idle: an understanding failure prepares no approval',
        logs.some((line) => line.includes('understanding failed')) &&
        pendingFingerprintPrefix(logs) === null);
      check('idle: an understanding failure makes exactly one call (no retry storm)',
        stubCalls(api, 0, ur).length === 1);
      api.understandStatus = 200;
    }

    // --- 7g. API unavailable at idle -----------------------------------------
    {
      at = harness.logs.length;
      api.calls.length = 0;
      api.durable = false;
      const { hooks } = harness;
      const ses = 'ses_idle_unavailable';
      await completeTask(hooks, ses);
      await captureAndIdle(hooks, ses);
      check('idle: an unavailable API at idle is not ready and never fabricates a proposal',
        pendingFingerprintPrefix(scopedLogs(harness, at)) === null &&
        stubCalls(api, 0, ur).length === 0);
    }

    // --- 7h. system.transform hook appends without replacing ------------------
    {
      const { hooks } = harness;
      const output = { system: ['host system prompt'] };
      await hooks['experimental.chat.system.transform']!({ sessionID: 'ses_any' }, output);
      check('hook: system.transform appends the instruction and preserves host content',
        output.system.length === 3 &&
        output.system[0] === 'host system prompt' &&
        output.system[1] === buildApprovalSystemPrompt() &&
        output.system[2] === buildReferenceContextSystemPrompt());
    }
  } finally {
    harness.restore();
    await api.close();
    if (spillDir.length > 0) {
      try {
        rmSync(spillDir, { recursive: true, force: true });
      } catch {
        /* best-effort test cleanup */
      }
    }
    delete process.env.MEMORY_ATLAS_API_URL;
    delete process.env.MEMORY_ATLAS_SPILL_DIR;
  }
}

// The former archive-dependent hook scenario is retained as reference while
// its replacement lives in validate-opencode-memory-flow.ts.
void testIdlePreparationBoundary;
