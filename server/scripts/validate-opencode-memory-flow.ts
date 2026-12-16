/** Validate the transient OpenCode -> proposal -> natural approval flow without a live database or model. */
import { parseContext } from '../src/api/requestValidation';

const checks: string[] = [];
function check(name: string, ok: boolean): void {
  console.log(`[${ok ? 'PASS' : 'FAIL'}] ${name}`);
  if (!ok) checks.push(name);
}

interface RecordedCall { url: string; body: unknown }
interface TestPart { type: string; id?: string; sessionID?: string; messageID?: string; text?: string; synthetic?: boolean }

async function main(): Promise<void> {
  check('context API accepts the latency-sensitive no-annotation option',
    parseContext({ query: 'RBAC reuse', includeApplicability: false }).includeApplicability === false);
  process.env.MEMORY_ATLAS_API_URL = 'http://memory-atlas.test';
  const originalFetch = globalThis.fetch;
  const originalLog = console.error;
  const calls: RecordedCall[] = [];
  const toasts: string[] = [];
  const appLogMessages: string[] = [];
  const appClient = {
    marker: 'bound-client',
    async log(this: { marker: string }, input: { body: { message: string } }): Promise<unknown> {
      if (this.marker !== 'bound-client') throw new Error('app.log lost its client receiver');
      appLogMessages.push(input.body.message);
      return {};
    },
  };
  const tuiClient = {
    marker: 'bound-tui',
    async showToast(this: { marker: string }, input: { body: { variant: string; message: string } }): Promise<unknown> {
      if (this.marker !== 'bound-tui') throw new Error('tui.showToast lost its client receiver');
      toasts.push(`${input.body.variant}:${input.body.message}`);
      return {};
    },
  };
  let previewStatus = 200;
  let previewGate: Promise<void> | null = null;
  let decisionGate: Promise<void> | null = null;
  let decisionFailuresToSimulate = 0;
  const durableProposals = new Map<string, Record<string, unknown>>();
  const proposalVersions = new Map<string, number>();
  globalThis.fetch = async (input, init) => {
    const url = typeof input === 'string' ? input : input instanceof URL ? input.href : input.url;
    let body: unknown;
    try { body = typeof init?.body === 'string' ? JSON.parse(init.body) as unknown : undefined; } catch { body = undefined; }
    calls.push({ url, body });
    if (url.endsWith('/api/session-understanding/preview')) {
      if (previewGate !== null) await previewGate;
      return Response.json({
        status: 'success',
        topics: previewStatus === 200 ? [{
          title: 'Server-side manager authorization',
          summary: 'Check manager permission on the server for every leave approval.',
          document: 'Every approval must enforce manager permission on the server.',
          confidence: 0.91,
          supportingRecordIds: ['00000000-0000-7000-8000-000000000001'],
        }] : [],
        sessionSynthesis: { status: 'ready' },
      }, { status: previewStatus });
    }
    if (url.endsWith('/api/external-session-proposals')) {
      const proposalBody = body as {
        externalRef?: string; candidateId?: string; proposal?: Record<string, unknown>;
        proposalContext?: Record<string, unknown>;
      } | undefined;
      const externalRef = proposalBody?.externalRef ?? '';
      const candidateId = proposalBody?.candidateId ?? '';
      const existing = durableProposals.get(`${externalRef}:${candidateId}`);
      if (existing) return Response.json(existing, { status: 201 });
      const version = (proposalVersions.get(externalRef) ?? 0) + 1;
      proposalVersions.set(externalRef, Math.max(proposalVersions.get(externalRef) ?? 0, version));
      const record = {
        id: `proposal-${candidateId.slice(0, 8)}`,
        externalRef,
        candidateId,
        decision: 'pending',
        actor: 'human',
        proposalVersion: version,
        proposal: proposalBody?.proposal,
        proposalContext: proposalBody?.proposalContext,
        createdAt: new Date().toISOString(),
      };
      durableProposals.set(`${externalRef}:${candidateId}`, record);
      return Response.json(record, { status: 201 });
    }
    if (/\/api\/external-session-proposals\/[^/]+\/presented$/.test(url)) {
      const candidateId = decodeURIComponent(url.split('/').at(-2) ?? '');
      const presented = body as { externalRef?: string; proposalVersion?: number } | undefined;
      const record = durableProposals.get(`${presented?.externalRef ?? ''}:${candidateId}`);
      if (!record || record.decision !== 'pending' || record.proposalVersion !== presented?.proposalVersion) {
        return Response.json({ error: 'not pending' }, { status: 409 });
      }
      record.presentedAt = new Date().toISOString();
      return new Response(null, { status: 204 });
    }
    if (/\/api\/external-session-proposals\/[^/]+$/.test(url)) {
      const sessionId = decodeURIComponent(url.split('/').at(-1) ?? '');
      return Response.json([...durableProposals.values()].filter((record) =>
        record.decision === 'pending' && typeof record.externalRef === 'string' &&
        record.externalRef.startsWith(`opencode://session/${encodeURIComponent(sessionId)}/task/`)));
    }
    if (url.endsWith('/api/external-session-decisions')) {
      if (decisionGate !== null) await decisionGate;
      if (decisionFailuresToSimulate > 0) {
        decisionFailuresToSimulate -= 1;
        return Response.json({ error: 'simulated uncertain write response' }, { status: 500 });
      }
      const decisionBody = body as {
        candidateId?: string; decision?: string; actor?: string; externalRef?: string;
        proposal?: Record<string, unknown>; proposalVersion?: number;
      } | undefined;
      const decision = {
        id: 'decision-confirmation-test',
        candidateId: decisionBody?.candidateId,
        decision: decisionBody?.decision,
        actor: decisionBody?.actor,
        externalRef: decisionBody?.externalRef,
        ...(decisionBody?.proposal === undefined ? {} : { memoryId: decisionBody.proposal.id }),
        ...(decisionBody?.proposalVersion === undefined ? {} : { proposalVersion: decisionBody.proposalVersion }),
      };
      const proposalRecord = durableProposals.get(`${decisionBody?.externalRef ?? ''}:${decisionBody?.candidateId ?? ''}`);
      if (proposalRecord && proposalRecord.proposalVersion === decisionBody?.proposalVersion) {
        proposalRecord.decision = decisionBody?.decision ?? 'pending';
        proposalRecord.decidedAt = new Date().toISOString();
      }
      return Response.json({
        decision,
        ...(decisionBody?.proposal === undefined ? {} : { memory: decisionBody.proposal }),
      }, { status: 201 });
    }
    if (url.endsWith('/context/compile')) return Response.json({ items: [], rendered: '' });
    return Response.json({ error: 'unexpected request' }, { status: 404 });
  };
  console.error = () => {};

  try {
    const { MemoryAtlasPlugin } = await import('../src/native-plugin/main');
    const hooks = await MemoryAtlasPlugin({ client: {
      app: appClient,
      tui: tuiClient,
    } });
    check('plugin initialization preserves the OpenCode app client receiver and registers its proposal tool',
      appLogMessages.some((message) => message.startsWith('plugin.initialized')) &&
      typeof hooks.tool?.memory_atlas_propose?.execute === 'function');
    const questionToolDefinition = { description: 'Ask the user questions.', parameters: {} };
    await hooks['tool.definition']?.({ toolID: 'question' }, questionToolDefinition);
    check('question tool is guided to present native proposal approval choices',
      questionToolDefinition.description.includes('native question tool') &&
      questionToolDefinition.description.includes('custom answer is revision guidance, never approval'));

    const prepareNativeProposal = async (session: string): Promise<void> => {
      await hooks['chat.message']?.({ sessionID: session }, {
        parts: [{ type: 'text', text: 'Implement manager-only leave approvals.' }],
      });
      await hooks.event?.({ event: { type: 'message.updated', properties: { info: {
        id: `${session}-assistant`, role: 'assistant', sessionID: session,
      } } } });
      await hooks.event?.({ event: { type: 'message.part.updated', properties: { part: {
        type: 'text', messageID: `${session}-assistant`,
        text: 'The manager authorization change is complete. Tests passed.',
      } } } });
      await hooks.event?.({ event: { type: 'session.idle', properties: { sessionID: session } } });
    };
    const nativeQuestionArgs = {
      questions: [{
        header: 'Memory Atlas',
        question: 'Proposed Memory Atlas entry — "Server-side manager authorization"\n\nCheck manager permission on the server for every leave approval.\n\nWould you like Memory Atlas to save this summary?',
        options: [
          { label: 'Yes — Attempt to save this entry.', description: 'Save the proposal shown above.' },
          { label: 'No — Do not save anything.', description: 'Reject this proposal.' },
        ],
        custom: false,
        multiple: false,
      }],
    };
    const nativeYesSession = 'ses_native_question_yes';
    await prepareNativeProposal(nativeYesSession);
    const mutableNativeQuestion = structuredClone(nativeQuestionArgs) as { questions: Array<Record<string, unknown>> };
    await hooks['tool.execute.before']?.({ tool: 'question', sessionID: nativeYesSession, callID: 'native-yes' }, { args: mutableNativeQuestion });
    check('native proposal question keeps the custom-answer option enabled',
      mutableNativeQuestion.questions[0]?.custom === true);
    const nativeYesOutput = { title: 'Asked 1 question', output: 'User has answered your questions.', metadata: {
      answers: [[ 'Yes — Attempt to save this entry.' ]],
    } as unknown };
    await hooks['tool.execute.after']?.({ tool: 'question', sessionID: nativeYesSession, callID: 'native-yes', args: nativeQuestionArgs }, nativeYesOutput);
    const nativeYesCall = calls.findLast((call) => call.url.endsWith('/api/external-session-decisions'));
    const nativeYesBody = nativeYesCall?.body as { decision?: string; proposal?: unknown } | undefined;
    check('native Yes submits approval for the exact displayed proposal and returns verified IDs',
      nativeYesBody?.decision === 'approved' && nativeYesBody.proposal !== undefined &&
      typeof (nativeYesBody as { candidateId?: unknown } | undefined)?.candidateId === 'string' &&
      /^[a-f0-9]{64}$/.test((nativeYesBody as { candidateId: string }).candidateId) &&
      nativeYesOutput.output.includes('confirmed the database save (HTTP 201)') &&
      nativeYesOutput.output.includes('Memory ID:') && nativeYesOutput.output.includes('decision ID:'));

    const nativeNoSession = 'ses_native_question_no';
    await prepareNativeProposal(nativeNoSession);
    const nativeNoArgs = structuredClone(nativeQuestionArgs) as { questions: Array<Record<string, unknown>> };
    await hooks['tool.execute.before']?.({ tool: 'question', sessionID: nativeNoSession, callID: 'native-no' }, { args: nativeNoArgs });
    const nativeNoOutput = { title: 'Asked 1 question', output: 'User has answered your questions.', metadata: {
      answers: [[ 'No — Do not save anything.' ]],
    } as unknown };
    await hooks['tool.execute.after']?.({ tool: 'question', sessionID: nativeNoSession, callID: 'native-no', args: nativeQuestionArgs }, nativeNoOutput);
    const nativeNoCall = calls.findLast((call) => call.url.endsWith('/api/external-session-decisions'));
    const nativeNoBody = nativeNoCall?.body as { decision?: string; proposal?: unknown } | undefined;
    check('native No records rejection without attaching or saving a proposal',
      nativeNoBody?.decision === 'rejected' && nativeNoBody.proposal === undefined &&
      nativeNoOutput.output.includes('confirmed the rejection') &&
      nativeNoOutput.output.includes('No memory was saved'));

    const uncertainRetrySession = 'ses_native_unknown_write_retry';
    await prepareNativeProposal(uncertainRetrySession);
    const retryQuestion = structuredClone(nativeQuestionArgs) as { questions: Array<Record<string, unknown>> };
    await hooks['tool.execute.before']?.({ tool: 'question', sessionID: uncertainRetrySession, callID: 'retry-yes' }, { args: retryQuestion });
    const retryOutput = { title: 'Asked 1 question', output: 'User has answered your questions.', metadata: {
      answers: [[ 'Yes — Attempt to save this entry.' ]],
    } as unknown };
    const callsBeforeRetry = calls.filter((call) => call.url.endsWith('/api/external-session-decisions')).length;
    decisionFailuresToSimulate = 1;
    await hooks['tool.execute.after']?.({ tool: 'question', sessionID: uncertainRetrySession, callID: 'retry-yes', args: retryQuestion }, retryOutput);
    const retryCalls = calls.filter((call) => call.url.endsWith('/api/external-session-decisions')).slice(callsBeforeRetry);
    check('uncertain 5xx outcome is reconciled once with the same idempotent proposal before reporting status',
      retryCalls.length === 2 &&
      (retryCalls[0]?.body as { candidateId?: string } | undefined)?.candidateId ===
        (retryCalls[1]?.body as { candidateId?: string } | undefined)?.candidateId &&
      retryOutput.output.includes('confirmed the database save (HTTP 201)'));

    const nativeCustomSession = 'ses_native_question_custom';
    await prepareNativeProposal(nativeCustomSession);
    const nativeCustomArgs = structuredClone(nativeQuestionArgs) as { questions: Array<Record<string, unknown>> };
    await hooks['tool.execute.before']?.({ tool: 'question', sessionID: nativeCustomSession, callID: 'native-custom' }, { args: nativeCustomArgs });
    const decisionCountBeforeCustom = calls.filter((call) => call.url.endsWith('/api/external-session-decisions')).length;
    const nativeCustomOutput = { title: 'Asked 1 question', output: 'User has answered your questions.', metadata: {
      answers: [[ 'Keep the security rules but remove framework-specific details.' ]],
    } as unknown };
    await hooks['tool.execute.after']?.({ tool: 'question', sessionID: nativeCustomSession, callID: 'native-custom', args: nativeQuestionArgs }, nativeCustomOutput);
    check('custom native answer is passed back as revision guidance and never submits a decision',
      nativeCustomOutput.output.includes('not approval') &&
      calls.filter((call) => call.url.endsWith('/api/external-session-decisions')).length === decisionCountBeforeCustom);

    const nativeRevisionSession = 'ses_native_question_revision';
    await prepareNativeProposal(nativeRevisionSession);
    const nativeRevisionFeedback = { title: 'Asked 1 question', output: 'User has answered your questions.', metadata: {
      answers: [[ 'Keep the security rules but remove framework-specific details.' ]],
    } as unknown };
    await hooks['tool.execute.before']?.({ tool: 'question', sessionID: nativeRevisionSession, callID: 'revision-first' }, {
      args: structuredClone(nativeQuestionArgs),
    });
    await hooks['tool.execute.after']?.({ tool: 'question', sessionID: nativeRevisionSession, callID: 'revision-first', args: nativeQuestionArgs }, nativeRevisionFeedback);
    const revisionArgs = structuredClone(nativeQuestionArgs) as { questions: Array<Record<string, unknown>> };
    revisionArgs.questions[0]!.question = `MEMORY_ATLAS_REVISED_PROPOSAL\n${JSON.stringify({
      title: 'Framework-neutral manager approval security',
      summary: 'Enforce manager authorization on the server for every approval.',
      content: 'Every approval must verify the responsible manager on the server before changing state.',
    })}`;
    await hooks['tool.execute.before']?.({ tool: 'question', sessionID: nativeRevisionSession, callID: 'revision-second' }, { args: revisionArgs });
    check('custom revision is displayed as a fresh native question for the revised content',
      typeof revisionArgs.questions[0]?.question === 'string' &&
      revisionArgs.questions[0].question.includes('Framework-neutral manager approval security') &&
      revisionArgs.questions[0].question.includes('Enforce manager authorization on the server'));
    const nativeRevisionApproval = { title: 'Asked 1 question', output: 'User has answered your questions.', metadata: {
      answers: [[ 'Yes — Attempt to save this entry.' ]],
    } as unknown };
    await hooks['tool.execute.after']?.({ tool: 'question', sessionID: nativeRevisionSession, callID: 'revision-second', args: revisionArgs }, nativeRevisionApproval);
    const revisedDecisionCall = calls.findLast((call) => call.url.endsWith('/api/external-session-decisions'));
    const revisedDecisionBody = revisedDecisionCall?.body as {
      candidateId?: string; decision?: string; proposal?: { title?: string; content?: string };
    } | undefined;
    check('revised Yes saves the revised title and content under a new decision identity',
      revisedDecisionBody?.decision === 'approved' &&
      revisedDecisionBody.proposal?.title === 'Framework-neutral manager approval security' &&
      revisedDecisionBody.proposal.content === 'Every approval must verify the responsible manager on the server before changing state.' &&
      typeof revisedDecisionBody.candidateId === 'string' && /^[a-f0-9]{64}$/.test(revisedDecisionBody.candidateId));
    const sessionId = 'ses_transient_flow';
    let messageSequence = 0;
    const prompt = async (text: string): Promise<void> => {
      messageSequence += 1;
      await hooks['chat.message']?.({ sessionID: sessionId, messageID: `test-user-message-${messageSequence}` }, { parts: [{ type: 'text', text }] });
    };
    const assistant = async (id: string, text: string): Promise<void> => {
      await hooks.event?.({ event: { type: 'message.updated', properties: { info: { id, role: 'assistant', sessionID: sessionId } } } });
      await hooks.event?.({ event: { type: 'message.part.updated', properties: { part: { type: 'text', messageID: id, text } } } });
    };
    const idle = async (): Promise<void> => {
      await hooks.event?.({ event: { type: 'session.idle', properties: { sessionID: sessionId } } });
    };

    // Regression for the reported failure: the assistant asks the generic
    // save question in its completion turn, before post-turn analysis has had
    // a chance to register the proposal. The immediate yes must still bind to
    // that proposal after the idle handler prepares it.
    const earlyQuestionSession = 'ses_question_before_proposal';
    await hooks['chat.message']?.({ sessionID: earlyQuestionSession }, {
      parts: [{ type: 'text', text: 'Implement manager-only leave approvals.' }],
    });
    await hooks.event?.({ event: { type: 'message.updated', properties: { info: {
      id: 'early-question-assistant', role: 'assistant', sessionID: earlyQuestionSession,
    } } } });
    await hooks.event?.({ event: { type: 'message.part.updated', properties: { part: {
      type: 'text', messageID: 'early-question-assistant',
      text: 'The manager authorization change is complete. Would you like Memory Atlas to save this summary? Reply yes or no.',
    } } } });
    await hooks.event?.({ event: { type: 'session.idle', properties: { sessionID: earlyQuestionSession } } });
    const earlyYesCallsBefore = calls.filter((call) => call.url.endsWith('/api/external-session-decisions')).length;
    const earlyReply = { parts: [{ type: 'text', text: 'yes', id: 'early-yes-part', sessionID: earlyQuestionSession, messageID: 'early-yes-message' }] as TestPart[] };
    await hooks['chat.message']?.({ sessionID: earlyQuestionSession, messageID: 'early-yes-message' }, earlyReply);
    const earlyDecision = calls.filter((call) => call.url.endsWith('/api/external-session-decisions'))[earlyYesCallsBefore];
    const earlyStillPending = [...durableProposals.values()].some((record) =>
      typeof record.externalRef === 'string' && record.externalRef.includes('ses_question_before_proposal') &&
      record.decision === 'pending');
    check('regression: immediate natural yes submits no decision when the assistant asks before idle-time proposal preparation',
      earlyDecision === undefined && earlyStillPending);
    const earlyDecisionResult = earlyReply.parts.find((part) => part.synthetic === true)?.text ?? '';
    check('regression: natural yes turn claims no verified HTTP 201 save before generation',
      !earlyDecisionResult.includes('confirmed the database save (HTTP 201)') &&
      !earlyDecisionResult.includes('Memory ID:') && !earlyDecisionResult.includes('decision ID:'));

    // A direct Memory Atlas save request is a capture intent, not a task
    // completion cue. It must create a proposal candidate even when the
    // assistant simply drafts the entry and asks for approval.
    const explicitSaveSession = 'ses_explicit_memory_save_request';
    await hooks['chat.message']?.({ sessionID: explicitSaveSession }, {
      parts: [{ type: 'text', text: 'Review my instructions, draft a concise Memory Atlas entry and ask before saving it for future use.' }],
    });
    const explicitTurnSystem = { system: [] as string[] };
    await hooks['experimental.chat.system.transform']?.({ sessionID: explicitSaveSession }, explicitTurnSystem);
    check('same-turn prompt tells the assistant to finish the draft and ask the human for review',
      explicitTurnSystem.system.join('\n').includes('The developer explicitly asked to preserve information in Memory Atlas') &&
      explicitTurnSystem.system.join('\n').includes('Do not say that no proposal is pending') &&
      explicitTurnSystem.system.join('\n').includes('do not suggest /atlas capture'));
    await hooks.event?.({ event: { type: 'message.updated', properties: { info: {
      id: 'explicit-save-assistant', role: 'assistant', sessionID: explicitSaveSession,
    } } } });
    await hooks.event?.({ event: { type: 'message.part.updated', properties: { part: {
      type: 'text', messageID: 'explicit-save-assistant',
      text: 'Draft: Apply server authorization to every manager approval. Would you like Memory Atlas to save this summary? Reply yes or no.',
    } } } });
    await hooks.event?.({ event: { type: 'session.idle', properties: { sessionID: explicitSaveSession } } });
    const explicitPrompt = { system: [] as string[] };
    await hooks['experimental.chat.system.transform']?.({ sessionID: explicitSaveSession }, explicitPrompt);
    check('explicit Memory Atlas save request prepares a proposal without relying on completion wording',
      explicitPrompt.system.join('\n').includes('PENDING MEMORY ATLAS PROPOSAL') &&
      calls.some((call) => call.url.endsWith('/api/session-understanding/preview') &&
        (call.body as { records?: Array<{ content?: string }> } | undefined)?.records?.some((record) =>
          record.content?.includes('Review my instructions'))));
    const explicitDecisionCount = calls.filter((call) => call.url.endsWith('/api/external-session-decisions')).length;
    const explicitReply = { parts: [{ type: 'text', text: 'yes', id: 'explicit-yes-part', sessionID: explicitSaveSession, messageID: 'explicit-yes-message' }] as TestPart[] };
    await hooks['chat.message']?.({ sessionID: explicitSaveSession, messageID: 'explicit-yes-message' }, explicitReply);
    const explicitStillPending = [...durableProposals.values()].some((record) =>
      typeof record.externalRef === 'string' && record.externalRef.includes('ses_explicit_memory_save_request') &&
      record.decision === 'pending');
    check('yes after the explicit save proposal submits no governed decision',
      calls.filter((call) => call.url.endsWith('/api/external-session-decisions')).length === explicitDecisionCount &&
      explicitStillPending);
    check('explicit save natural reply claims no verified save confirmation',
      explicitReply.parts.some((part) => part.synthetic === true &&
        typeof part.id === 'string' && part.id.startsWith('prt_') && part.sessionID === explicitSaveSession && part.messageID === 'explicit-yes-message' &&
        part.text?.includes('No decision was submitted and no save is confirmed')) &&
      !explicitReply.parts.some((part) => part.synthetic === true &&
        (part.text?.includes('confirmed the database save (HTTP 201)') ||
          part.text?.includes('Memory ID:') || part.text?.includes('decision ID:'))));
    const explicitNativeArgs = structuredClone(nativeQuestionArgs) as { questions: Array<Record<string, unknown>> };
    await hooks['tool.execute.before']?.({ tool: 'question', sessionID: explicitSaveSession, callID: 'explicit-native-yes' }, { args: explicitNativeArgs });
    const explicitNativeOutput = { title: 'Asked 1 question', output: 'User has answered your questions.', metadata: {
      answers: [[ 'Yes — Attempt to save this entry.' ]],
    } as unknown };
    const toastCountBeforeNative = toasts.length;
    const nativeDecisionCount = calls.filter((call) => call.url.endsWith('/api/external-session-decisions')).length;
    let releaseDecision!: () => void;
    decisionGate = new Promise<void>((resolve) => { releaseDecision = resolve; });
    const explicitNativeTurn = hooks['tool.execute.after']?.({ tool: 'question', sessionID: explicitSaveSession, callID: 'explicit-native-yes', args: nativeQuestionArgs }, explicitNativeOutput);
    for (let attempt = 0; attempt < 20 &&
      calls.filter((call) => call.url.endsWith('/api/external-session-decisions')).length === nativeDecisionCount; attempt += 1) {
      await Promise.resolve();
    }
    check('native approval stays blocked while the Memory Atlas database decision is pending',
      calls.filter((call) => call.url.endsWith('/api/external-session-decisions')).length > nativeDecisionCount &&
      !explicitNativeOutput.output.includes('confirmed the database save (HTTP 201)'));
    releaseDecision();
    await explicitNativeTurn;
    decisionGate = null;
    const explicitNativeDecision = calls.filter((call) => call.url.endsWith('/api/external-session-decisions'))[nativeDecisionCount];
    check('native Yes for the explicit save proposal submits the governed decision with verified IDs',
      (explicitNativeDecision?.body as { decision?: string; proposal?: unknown } | undefined)?.decision === 'approved' &&
      (explicitNativeDecision?.body as { proposal?: unknown } | undefined)?.proposal !== undefined &&
      explicitNativeOutput.output.includes('confirmed the database save (HTTP 201)') &&
      explicitNativeOutput.output.includes('Memory ID:') && explicitNativeOutput.output.includes('decision ID:'));
    const duplicateBefore = calls.filter((call) => call.url.endsWith('/api/external-session-decisions')).length;
    const duplicateReply = { parts: [{ type: 'text', text: 'yes', id: 'duplicate-yes-part', sessionID: explicitSaveSession, messageID: 'duplicate-yes-message' }] as TestPart[] };
    await hooks['chat.message']?.({ sessionID: explicitSaveSession, messageID: 'duplicate-yes-message' }, duplicateReply);
    check('repeated yes after confirmation is reported without submitting a duplicate decision',
      calls.filter((call) => call.url.endsWith('/api/external-session-decisions')).length === duplicateBefore &&
      duplicateReply.parts.some((part) => part.synthetic && part.text?.includes('already confirmed')));
    const nativeToasts = toasts.slice(toastCountBeforeNative);
    check('native approval progress and completion are surfaced through OpenCode toasts',
      nativeToasts.some((toast) => toast.includes('Checking the selected proposal')) &&
      nativeToasts.some((toast) => toast.includes('Submitting your decision')) &&
      nativeToasts.some((toast) => toast.includes('saved and verified')));

    // OpenCode does not await event hooks. Simulate an idle-time preview still
    // running when the user's immediate yes enters the awaited chat.message hook.
    const raceSession = 'ses_delayed_proposal_race';
    let releasePreview!: () => void;
    previewGate = new Promise<void>((resolve) => { releasePreview = resolve; });
    await hooks['chat.message']?.({ sessionID: raceSession }, {
      parts: [{ type: 'text', text: 'Implement manager-only leave approvals.' }],
    });
    await hooks.event?.({ event: { type: 'message.updated', properties: { info: {
      id: 'race-assistant', role: 'assistant', sessionID: raceSession,
    } } } });
    await hooks.event?.({ event: { type: 'message.part.updated', properties: { part: {
      type: 'text', messageID: 'race-assistant',
      text: 'The authorization change is complete. Would you like Memory Atlas to save this summary? Reply yes or no.',
    } } } });
    const idleInBackground = hooks.event?.({ event: {
      type: 'session.idle', properties: { sessionID: raceSession },
    } });
    const raceDecisionCount = calls.filter((call) => call.url.endsWith('/api/external-session-decisions')).length;
    const raceReply = { parts: [{ type: 'text', text: 'yes', id: 'race-yes-part', sessionID: raceSession, messageID: 'race-yes-message' }] as TestPart[] };
    const immediateYes = hooks['chat.message']?.({ sessionID: raceSession, messageID: 'race-yes-message' }, raceReply);
    await Promise.resolve();
    const didWaitForPreparation = calls.filter((call) => call.url.endsWith('/api/external-session-decisions')).length === raceDecisionCount;
    releasePreview();
    await Promise.all([idleInBackground, immediateYes]);
    previewGate = null;
    const raceDecision = calls.filter((call) => call.url.endsWith('/api/external-session-decisions'))[raceDecisionCount];
    const raceStillPending = [...durableProposals.values()].some((record) =>
      typeof record.externalRef === 'string' && record.externalRef.includes('ses_delayed_proposal_race') &&
      record.decision === 'pending');
    check('race: immediate natural yes waits for proposal preparation but submits no decision',
      didWaitForPreparation && raceDecision === undefined && raceStillPending &&
      !raceReply.parts.some((part) => part.synthetic === true && part.text?.includes('confirmed the database save (HTTP 201)')));

    await prompt('I am implementing manager-only leave approvals.');
    const transformed = { messages: [{ info: { role: 'user' }, parts: [{ type: 'text', text: 'I am implementing manager-only leave approvals.' }] }] };
    await hooks['experimental.chat.messages.transform']?.({}, transformed);
    const compile = calls.find((call) => call.url.endsWith('/api/context/compile'));
    check('interactive retrieval skips the extra model annotation call',
      (compile?.body as { includeApplicability?: unknown } | undefined)?.includeApplicability === false);
    await assistant('assistant-1', 'The server-side authorization change is complete. Tests passed.');
    await idle();
    const preview = calls.find((call) => call.url.endsWith('/api/session-understanding/preview'));
    const previewBody = preview?.body as { session?: Record<string, unknown>; records?: Array<Record<string, unknown>> } | undefined;
    check('completed task sends only a bounded conversation slice for temporary analysis',
      previewBody?.records?.length === 2 && previewBody.records.every((record) =>
        !('id' in record) && !('sessionId' in record)));
    check('preview does not upload or store a full session transcript',
      !calls.some((call) => call.url.endsWith('/api/sessions')));

    const system = { system: [] as string[] };
    await hooks['experimental.chat.system.transform']?.({ sessionID: sessionId }, system);
    check('AI receives the specific proposal and native question instructions',
      system.system.join('\n').includes('Server-side manager authorization') &&
      system.system.join('\n').includes('OpenCode\'s native question tool') &&
      system.system.join('\n').includes('Yes — Attempt to save this entry.') &&
      system.system.join('\n').includes('Point out meaningful differences and unknowns') &&
      system.system.join('\n').includes('Do not call a memory approved unless explicit approval evidence is included'));

    await prompt('Please give me a short update on the finished task.');
    await assistant('assistant-2', 'Memory Atlas found a useful summary: Server-side manager authorization. Would you like Memory Atlas to save this summary? Reply yes or no.');
    await idle();
    await prompt('yes');
    const decision = calls.find((call) => call.url.endsWith('/api/external-session-decisions'));
    const decisionBody = decision?.body as { decision?: string; externalRef?: string; proposal?: { sources?: Array<Record<string, unknown>> } } | undefined;
    check('immediate natural yes sends a human approval for the OpenCode task reference',
      decisionBody?.decision === 'approved' && Boolean(decisionBody.externalRef?.startsWith('opencode://session/')));
    check('approved summary cites the external OpenCode session instead of archived raw records',
      decisionBody?.proposal?.sources?.length === 1 &&
      decisionBody.proposal.sources[0].kind === 'external' &&
      decisionBody.proposal.sources[0].externalRef === decisionBody.externalRef);

    const otherSession = 'ses_unasked_yes';
    await hooks['chat.message']?.({ sessionID: otherSession }, { parts: [{ type: 'text', text: 'Fix the navigation bug.' }] });
    await hooks.event?.({ event: { type: 'message.updated', properties: { info: { id: 'assistant-3', role: 'assistant', sessionID: otherSession } } } });
    await hooks.event?.({ event: { type: 'message.part.updated', properties: { part: { type: 'text', messageID: 'assistant-3', text: 'The fix is complete. Tests passed.' } } } });
    await hooks.event?.({ event: { type: 'session.idle', properties: { sessionID: otherSession } } });
    const secondSystem = { system: [] as string[] };
    await hooks['experimental.chat.system.transform']?.({ sessionID: otherSession }, secondSystem);
    const decisionsBeforeUnaskedYes = calls.filter((call) => call.url.endsWith('/api/external-session-decisions')).length;
    await hooks['chat.message']?.({ sessionID: otherSession }, { parts: [{ type: 'text', text: 'yes' }] });
    check('a yes without the immediately preceding proposal question cannot save anything',
      calls.filter((call) => call.url.endsWith('/api/external-session-decisions')).length === decisionsBeforeUnaskedYes);

    const failedSession = 'ses_provider_failure';
    previewStatus = 503;
    await hooks['chat.message']?.({ sessionID: failedSession }, { parts: [{ type: 'text', text: 'Finish the retry-safe permission change.' }] });
    await hooks.event?.({ event: { type: 'message.updated', properties: { info: { id: 'assistant-4', role: 'assistant', sessionID: failedSession } } } });
    await hooks.event?.({ event: { type: 'message.part.updated', properties: { part: { type: 'text', messageID: 'assistant-4', text: 'The permission change is complete. Tests passed.' } } } });
    await hooks.event?.({ event: { type: 'session.idle', properties: { sessionID: failedSession } } });
    const failurePrompt = { system: [] as string[] };
    await hooks['experimental.chat.system.transform']?.({ sessionID: failedSession }, failurePrompt);
    check('analysis failure produces no fabricated proposal',
      !failurePrompt.system.join('\n').includes('PENDING MEMORY ATLAS PROPOSAL'));

    // If a transient preview fails during the assistant's save-question turn,
    // the immediate human approval retries that exact explicit request once.
    // A proposal is submitted only if the retry returns one and the governed
    // decision endpoint confirms it.
    const retrySession = 'ses_explicit_save_preview_retry';
    await hooks['chat.message']?.({ sessionID: retrySession }, {
      parts: [{ type: 'text', text: 'Keep these frontend standards in Memory Atlas for future React setup work.' }],
    });
    await hooks.event?.({ event: { type: 'message.updated', properties: { info: {
      id: 'retry-assistant', role: 'assistant', sessionID: retrySession,
    } } } });
    await hooks.event?.({ event: { type: 'message.part.updated', properties: { part: {
      type: 'text', messageID: 'retry-assistant',
      text: 'Draft: Use the team React standards for new frontend applications. Would you like Memory Atlas to save this summary? Reply yes or no.',
    } } } });
    previewStatus = 503;
    const retryPreviewCount = calls.filter((call) => call.url.endsWith('/api/session-understanding/preview')).length;
    await hooks.event?.({ event: { type: 'session.idle', properties: { sessionID: retrySession } } });
    const decisionsBeforeRetry = calls.filter((call) => call.url.endsWith('/api/external-session-decisions')).length;
    previewStatus = 200;
    const retryReply = { parts: [{ type: 'text', text: 'yes', id: 'retry-yes-part', sessionID: retrySession, messageID: 'retry-yes-message' }] as TestPart[] };
    await hooks['chat.message']?.({ sessionID: retrySession, messageID: 'retry-yes-message' }, retryReply);
    const retryDecision = calls.filter((call) => call.url.endsWith('/api/external-session-decisions'))[decisionsBeforeRetry];
    const retryStillPending = [...durableProposals.values()].some((record) =>
      typeof record.externalRef === 'string' && record.externalRef.includes('ses_explicit_save_preview_retry') &&
      record.decision === 'pending');
    check('explicit save natural reply retries a failed preview but submits no decision',
      calls.filter((call) => call.url.endsWith('/api/session-understanding/preview')).length === retryPreviewCount + 2 &&
      retryDecision === undefined && retryStillPending);
    check('retry result claims no save happened instead of authoritative confirmation',
      retryReply.parts.some((part) => part.synthetic === true &&
        typeof part.id === 'string' && part.sessionID === retrySession && part.messageID === 'retry-yes-message' &&
        part.text?.includes('No decision was submitted and no save is confirmed')) &&
      !retryReply.parts.some((part) => part.synthetic === true &&
        part.text?.includes('confirmed the database save (HTTP 201)')));

    const agentToolSession = 'ses_agent_invocable_proposal';
    previewStatus = 503;
    await prepareNativeProposal(agentToolSession);
    previewStatus = 200;
    const stagedResult = await hooks.tool?.memory_atlas_propose.execute({
      title: 'Enforce manager authorization on the server',
      summary: 'Every leave approval must verify manager authorization on the server.',
      content: 'Perform the authorization check in the server-side approval handler before changing leave state.',
    }, { sessionID: agentToolSession });
    const staged = typeof stagedResult === 'string'
      ? JSON.parse(stagedResult) as { status?: string; candidateId?: string; proposalVersion?: number }
      : {};
    const stagedCall = calls.findLast((call) => call.url.endsWith('/api/external-session-proposals'));
    const stagedBody = stagedCall?.body as { proposal?: { title?: string; content?: string }; candidateId?: string } | undefined;
    check('agent-callable proposal tool stages bounded task knowledge and returns durable identity without approving', Boolean(
      staged.status === 'pending' && typeof staged.candidateId === 'string' &&
      typeof staged.proposalVersion === 'number' && stagedBody?.candidateId === staged.candidateId &&
      stagedBody.proposal?.title === 'Enforce manager authorization on the server' &&
      stagedBody.proposal.content?.includes('Perform the authorization check') &&
      !calls.some((call) => call.url.endsWith('/api/external-session-decisions') &&
        (call.body as { candidateId?: string } | undefined)?.candidateId === staged.candidateId)));
    const stagedSystem = { system: [] as string[] };
    await hooks['experimental.chat.system.transform']?.({ sessionID: agentToolSession }, stagedSystem);
    check('staged proposal is supplied to the next turn for a native approval question',
      stagedSystem.system.join('\n').includes('PENDING MEMORY ATLAS PROPOSAL') &&
      stagedSystem.system.join('\n').includes('Enforce manager authorization on the server'));
    const toolQuestion = { questions: [{
      header: 'Memory Atlas',
      question: 'Proposed Memory Atlas entry — "Enforce manager authorization on the server"\n\nEvery leave approval must verify manager authorization on the server.\n\nWould you like Memory Atlas to save this summary?',
      options: [
        { label: 'Yes — Attempt to save this entry.', description: 'Save the proposal shown above.' },
        { label: 'No — Do not save anything.', description: 'Reject this proposal.' },
      ],
      custom: false,
      multiple: false,
    }] };
    await hooks['tool.execute.before']?.({ tool: 'question', sessionID: agentToolSession, callID: 'agent-tool-question' }, { args: toolQuestion });
    const toolQuestionOutput = { title: 'Asked 1 question', output: 'User has answered your questions.', metadata: {
      answers: [[ 'Yes — Attempt to save this entry.' ]],
    } as unknown };
    await hooks['tool.execute.after']?.({ tool: 'question', sessionID: agentToolSession, callID: 'agent-tool-question', args: toolQuestion }, toolQuestionOutput);
    const toolDecision = calls.findLast((call) => call.url.endsWith('/api/external-session-decisions'))?.body as
      { candidateId?: string; proposalVersion?: number; decision?: string } | undefined;
    check('staged proposal binds the native question and Yes to the same durable version',
      toolQuestion.questions[0]?.custom === true && toolDecision?.decision === 'approved' &&
      toolDecision.candidateId === staged.candidateId && toolDecision.proposalVersion === staged.proposalVersion &&
      toolQuestionOutput.output.includes('confirmed the database save (HTTP 201)'));

    const openSaveSession = 'ses_open_save_request_refusal';
    previewStatus = 200;
    const proposalsBeforeOpenSave = calls.filter((call) => call.url.endsWith('/api/external-session-proposals')).length;
    const decisionsBeforeOpenSave = calls.filter((call) => call.url.endsWith('/api/external-session-decisions')).length;
    await hooks['chat.message']?.({ sessionID: openSaveSession }, {
      parts: [{ type: 'text', text: 'Save these delivery retry rules to Memory Atlas for future work.' }],
    });
    await hooks.event?.({ event: { type: 'message.updated', properties: { info: {
      id: 'open-save-assistant', role: 'assistant', sessionID: openSaveSession,
    } } } });
    await hooks.event?.({ event: { type: 'message.part.updated', properties: { part: {
      type: 'text', messageID: 'open-save-assistant',
      text: 'Draft: retry delivery up to three times with exponential backoff; drain the failed queue before stopping.',
    } } } });
    const openSaveResult = await hooks.tool?.memory_atlas_propose.execute({
      title: 'Delivery retry rules',
      summary: 'Retry delivery up to three times with exponential backoff and drain the failed queue.',
      content: 'Retry up to three times with exponential backoff; drain the failed queue before stopping.',
    }, { sessionID: openSaveSession });
    const openSaveParsed = typeof openSaveResult === 'string'
      ? JSON.parse(openSaveResult) as { status?: string; reason?: string; guidance?: string; nextAction?: string }
      : {};
    check('an explicit save request in the still-open exchange returns a distinct actionable refusal', Boolean(
      openSaveParsed.status === 'unavailable' && openSaveParsed.reason === 'explicit-save-request-open-exchange' &&
      typeof openSaveParsed.guidance === 'string' && openSaveParsed.guidance.includes('closes successfully') &&
      typeof openSaveParsed.nextAction === 'string'));
    check('the open-exchange refusal stages nothing and performs no canonical write', Boolean(
      calls.filter((call) => call.url.endsWith('/api/external-session-proposals')).length === proposalsBeforeOpenSave &&
      calls.filter((call) => call.url.endsWith('/api/external-session-decisions')).length === decisionsBeforeOpenSave &&
      !calls.some((call) => call.url.endsWith('/api/sessions'))));
    await hooks.event?.({ event: { type: 'session.idle', properties: { sessionID: openSaveSession } } });
    const afterCloseResult = await hooks.tool?.memory_atlas_propose.execute({
      title: 'Delivery retry rules',
      summary: 'Retry delivery up to three times with exponential backoff and drain the failed queue.',
      content: 'Retry up to three times with exponential backoff; drain the failed queue before stopping.',
    }, { sessionID: openSaveSession });
    const afterCloseParsed = typeof afterCloseResult === 'string'
      ? JSON.parse(afterCloseResult) as { status?: string; candidateId?: string; proposalVersion?: number }
      : {};
    check('after a successful close the explicit request proceeds through the existing pending pathway', Boolean(
      afterCloseParsed.status === 'pending' && typeof afterCloseParsed.candidateId === 'string' &&
      typeof afterCloseParsed.proposalVersion === 'number'));
    const afterCloseDecisionBefore = calls.filter((call) => call.url.endsWith('/api/external-session-decisions')).length;
    check('the after-close pending answer still requires the native question before any approval', Boolean(
      afterCloseParsed.status === 'pending' &&
      calls.filter((call) => call.url.endsWith('/api/external-session-decisions')).length === afterCloseDecisionBefore));

    const noCandidateSession = 'ses_missing_candidate_refusal';
    await hooks['chat.message']?.({ sessionID: noCandidateSession }, {
      parts: [{ type: 'text', text: 'Outline the quarter review sections.' }],
    });
    await hooks.event?.({ event: { type: 'message.updated', properties: { info: {
      id: 'outline-assistant', role: 'assistant', sessionID: noCandidateSession,
    } } } });
    await hooks.event?.({ event: { type: 'message.part.updated', properties: { part: {
      type: 'text', messageID: 'outline-assistant',
      text: 'Outline: introduce the quarter, list the metrics, summarize the deltas, then next steps.',
    } } } });
    const outlineResult = await hooks.tool?.memory_atlas_propose.execute({
      title: 'Quarter review outline',
      summary: 'Introduce the quarter, list the metrics, summarize the deltas, then next steps.',
      content: 'Introduce the quarter, list the metrics, summarize the deltas, then next steps.',
    }, { sessionID: noCandidateSession });
    const outlineParsed = typeof outlineResult === 'string'
      ? JSON.parse(outlineResult) as { status?: string; reason?: string; guidance?: string }
      : {};
    check('a missing candidate without an open explicit save request keeps the generic refusal', Boolean(
      outlineParsed.status === 'unavailable' && outlineParsed.reason === 'no-completed-task-candidate' &&
      outlineParsed.guidance === undefined));

    // Recreate the plugin process while a proposal is pending. The backend
    // record is the recovery source; a new native question must be presented
    // before any answer can approve it.
    const restartSession = 'ses_durable_restart';
    await prepareNativeProposal(restartSession);
    const oldQuestionArgs = structuredClone(nativeQuestionArgs) as { questions: Array<Record<string, unknown>> };
    await hooks['tool.execute.before']?.({ tool: 'question', sessionID: restartSession, callID: 'old-process-question' }, { args: oldQuestionArgs });
    const oldProposalCall = calls.findLast((call) => call.url.endsWith('/api/external-session-proposals'));
    const oldProposalBody = oldProposalCall?.body as { candidateId?: string; externalRef?: string } | undefined;
    const oldProposal = durableProposals.get(`${oldProposalBody?.externalRef ?? ''}:${oldProposalBody?.candidateId ?? ''}`) as
      { candidateId?: string; proposalVersion?: number } | undefined;
    const recoveredHooks = await MemoryAtlasPlugin({ client: {
      app: appClient,
      tui: tuiClient,
    } });
    const approvalsBeforeRestartYes = calls.filter((call) => call.url.endsWith('/api/external-session-decisions')).length;
    await recoveredHooks['chat.message']?.({ sessionID: restartSession, messageID: 'restart-old-yes' }, {
      parts: [{ type: 'text', text: 'yes', id: 'restart-old-yes-part', sessionID: restartSession, messageID: 'restart-old-yes' }],
    });
    check('restart: pending proposal reloads, but an old yes cannot approve before a new question is shown',
      calls.filter((call) => call.url.endsWith('/api/external-session-decisions')).length === approvalsBeforeRestartYes);
    const recoveredPrompt = { system: [] as string[] };
    await recoveredHooks['experimental.chat.system.transform']?.({ sessionID: restartSession }, recoveredPrompt);
    check('restart: the exact durable proposal is available to the assistant after process recreation',
      recoveredPrompt.system.join('\n').includes('PENDING MEMORY ATLAS PROPOSAL') &&
      recoveredPrompt.system.join('\n').includes('Server-side manager authorization'));
    const freshQuestionArgs = structuredClone(nativeQuestionArgs) as { questions: Array<Record<string, unknown>> };
    await recoveredHooks['tool.execute.before']?.({ tool: 'question', sessionID: restartSession, callID: 'new-process-question' }, { args: freshQuestionArgs });
    const recoveredYesOutput = { title: 'Asked 1 question', output: 'User has answered your questions.', metadata: {
      answers: [[ 'Yes — Attempt to save this entry.' ]],
    } as unknown };
    await recoveredHooks['tool.execute.after']?.({ tool: 'question', sessionID: restartSession, callID: 'new-process-question', args: freshQuestionArgs }, recoveredYesOutput);
    const restartDecisionCall = calls.findLast((call) => call.url.endsWith('/api/external-session-decisions'));
    const restartDecision = restartDecisionCall?.body as { candidateId?: string; proposalVersion?: number; decision?: string } | undefined;
    check('restart: fresh native approval submits the same durable candidate and version',
      restartDecision?.decision === 'approved' && restartDecision.candidateId === oldProposal?.candidateId &&
      restartDecision.proposalVersion === oldProposal?.proposalVersion);
    await recoveredHooks.dispose?.();
    await hooks.dispose?.();
    check('plugin disposal never uploads the raw OpenCode session',
      !calls.some((call) => call.url.endsWith('/api/sessions')));
  } finally {
    globalThis.fetch = originalFetch;
    console.error = originalLog;
    delete process.env.MEMORY_ATLAS_API_URL;
  }

  if (checks.length > 0) {
    console.error(`\nOPENCode MEMORY FLOW: ${checks.length} failure(s)`);
    process.exitCode = 1;
  } else {
    console.log('\nOPENCODE MEMORY FLOW: all checks passed');
  }
}

void main();
