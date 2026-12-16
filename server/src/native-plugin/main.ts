/**
 * Native OpenCode plugin for capture and reference-context delivery.
 * Capture and delivery remain separate from the user's provider authentication.
 * Injected reference parts are synthetic and excluded from captured evidence.
 */
import {
  NativeSessionCollector,
  buildApprovalSystemPrompt,
  buildApprovalResultPrompt,
  buildExplicitSaveRequestPrompt,
  buildPendingProposalPrompt,
  buildReferenceContextSystemPrompt,
  planReferenceInjection,
  type StoredApprovalProposal,
} from './pluginCore';
import type { ApprovalOutcome, ApprovalVerb } from './taskApprovals';
import type { CommandOutcome } from './taskOffers';
import { composeApprovalProposal, type ApprovalTopicView } from './taskProposal';
import { generateUuid7 } from '../infrastructure/uuid7';
import { fetchCompilePackage } from '../agent-capture/opencode/atlasDeliverySource';
import type { DeliveryMode } from '../application/services/contextDelivery';
import { z } from 'zod';

interface AgentProposalTool {
  description: string;
  args: Record<string, z.ZodType>;
  execute(args: { title: string; summary: string; content: string }, context: { sessionID: string }): Promise<string>;
}
import { createHash } from 'node:crypto';
import { isNaturalApprovalReply } from './taskApprovals';
import { isNaturalApprovalAffirmativeReply } from './taskApprovals';

// --- minimal structural types of the official surface (zero npm deps) -------
interface PartLike {
  type: string;
  id?: string;
  sessionID?: string;
  text?: string;
  synthetic?: boolean;
  messageID?: string;
}
interface EventEnvelope {
  event: {
    type: string;
    properties?: {
      info?: { id?: string; role?: string; sessionID?: string };
      part?: PartLike;
      sessionID?: string;
      error?: { message?: string } | string;
    };
  };
}
interface OutMessage {
  info?: { id?: string; role?: string };
  parts: PartLike[];
}
interface OpenCodePluginContext {
  client?: {
    app?: { log: (options: { body: { service: string; level: 'debug' | 'info' | 'warn' | 'error'; message: string } }) => Promise<unknown> };
    tui?: { showToast: (options: { body: { title?: string; message: string; variant: 'info' | 'success' | 'warning' | 'error'; duration?: number } }) => Promise<unknown> };
  };
}

const BASE = process.env.MEMORY_ATLAS_API_URL ?? 'http://localhost:4310';
const API_TOKEN = process.env.MEMORY_ATLAS_API_TOKEN;
const MODE: DeliveryMode =
  process.env.MEMORY_ATLAS_CONTEXT_REQUIRED === '1' ? 'required' : 'enhancement';
const TIMEOUT_MS = Number(process.env.MEMORY_ATLAS_CONTEXT_TIMEOUT_MS ?? '30000');
/** Bound for temporary task-slice understanding. */
const UNDERSTAND_TIMEOUT_MS = 120_000;

let writeLog: (line: string) => void = () => undefined;

function log(line: string): void {
  writeLog(line);
}

function showToast(
  context: OpenCodePluginContext | undefined,
  message: string,
  variant: 'info' | 'success' | 'warning' | 'error',
): void {
  const tui = context?.client?.tui;
  if (!tui) return;
  void tui.showToast({ body: { title: 'Memory Atlas', message, variant, duration: 5000 } }).catch(() => undefined);
}

function safeApiOrigin(value: string): string {
  try { return new URL(value).origin; } catch { return 'invalid-url'; }
}

/** Metadata-only command outcome logging. Never record content or identifiers beyond fingerprints. */
type ObservedOutcome = CommandOutcome | ApprovalOutcome;
function logCommandOutcome(ses: string, outcome: ObservedOutcome): void {
  if (!outcome.acted) {
    if (outcome.reason === 'stale') {
      log(`task approval refused: task moved since proposal ses=${ses}; a fresh proposal is needed`);
    } else if (outcome.reason === 'unknown-prefix') {
      log(`task approval ignored: unknown fingerprint prefix ses=${ses}`);
    }
    return;
  }
  if (outcome.action === 'approval-requested') {
    log(`task approval requested verb=${outcome.verb} fp=${outcome.fingerprint.slice(0, 12)} ses=${ses}`);
    return;
  }
  switch (outcome.action) {
    case 'boundary-noted':
      log(`task boundary noted ses=${ses}`);
      break;
    case 'capture-requested':
      log(`task decision: capture fp=${outcome.fingerprint.slice(0, 12)} ses=${ses}`);
      break;
    case 'handled-only':
      log(`task decision: capture-only fp=${outcome.fingerprint.slice(0, 12)} ses=${ses}`);
      break;
    case 'deferred':
      log(`task decision: ${outcome.via === 'no' ? 'declined' : 'deferred'} fp=${outcome.fingerprint.slice(0, 12)} ses=${ses}`);
      break;
    case 'status':
      if (outcome.offers.length === 0) {
        log(`task status: no candidates ses=${ses}`);
        break;
      }
      for (const offer of outcome.offers) {
        log(`task status fp=${offer.fingerprint} range=${offer.range} signal=${offer.signal} ` +
          `decision=${offer.decision} execution=${offer.execution}` +
          (offer.assessment === null
            ? ''
            : ` assessment=${offer.assessment.state}/v${offer.assessment.version}`) +
          (offer.decidedAssessment === null
            ? ''
            : ` decided=${offer.decidedAssessment.fingerprint}/v${offer.decidedAssessment.version}`) +
          ` ses=${ses}`);
      }
      break;
  }
}

/** Metadata-only surfacing for newly offered candidates. Best-effort log; pull via /atlas status. */
function logNewOffers(collector: NativeSessionCollector, ses: string): void {
  for (const offer of collector.drainOffers(ses)) {
    log(`task offer pending fp=${offer.fingerprint.slice(0, 12)} ` +
      `range=[${offer.seqFirst}, ${offer.seqLastExclusive}) signal=${offer.signal} ses=${ses}`);
  }
}

/** Minimal shape needed to resolve ranges against finalized records. */
/** Validated transient understanding response used for proposal composition. */
interface RangeUnderstandingOutcome {
  topics: ApprovalTopicView[];
  synthesis: string;
}

function isTopicView(value: unknown): value is ApprovalTopicView {
  if (typeof value !== 'object' || value === null) return false;
  const topic = value as Record<string, unknown>;
  return typeof topic.title === 'string' &&
    typeof topic.summary === 'string' &&
    Array.isArray(topic.supportingRecordIds);
}

/** Send only the finished topic slice; the endpoint does not archive it. */
async function understandTransientOnce(
  baseUrl: string,
  slice: NonNullable<ReturnType<NativeSessionCollector['buildTransientSlice']>>,
): Promise<{ ok: true; outcome: RangeUnderstandingOutcome } | { ok: false; reason: string }> {
  try {
    const response = await fetch(`${baseUrl.replace(/\/$/, '')}/api/session-understanding/preview`, {
      method: 'POST',
      headers: {
        'content-type': 'application/json',
        ...(API_TOKEN ? { authorization: `Bearer ${API_TOKEN}` } : {}),
      },
      body: JSON.stringify(slice),
      signal: AbortSignal.timeout(UNDERSTAND_TIMEOUT_MS),
    });
    if (response.status === 504) return { ok: false, reason: 'timeout' };
    if (response.status === 429) return { ok: false, reason: 'rate_limit' };
    if (response.status === 409) return { ok: false, reason: 'understanding-running' };
    if (response.status !== 200) return { ok: false, reason: `http-${response.status}` };
    let body: unknown;
    try {
      body = await response.json();
    } catch {
      return { ok: false, reason: 'malformed' };
    }
    if (!body || typeof body !== 'object' || Array.isArray(body)) return { ok: false, reason: 'malformed' };
    const record = body as { topics?: unknown; sessionSynthesis?: { status?: unknown } };
    if (!Array.isArray(record.topics)) return { ok: false, reason: 'malformed' };
    return {
      ok: true,
      outcome: {
        topics: record.topics.filter(isTopicView),
        synthesis: typeof record.sessionSynthesis?.status === 'string' ? record.sessionSynthesis.status : 'unknown',
      },
    };
  } catch (error) {
    const aborted = error instanceof Error && error.name === 'TimeoutError';
    return { ok: false, reason: aborted ? 'timeout' : 'unavailable' };
  }
}

type DecisionPostOutcome =
  | { ok: true; decisionId: string; memoryId?: string }
  | { ok: false; reason: 'conflict' | 'unavailable' | string };

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

interface DurableProposalResult {
  proposalVersion: number;
  decision: string;
  candidateId: string;
}

async function persistExternalProposal(
  stored: StoredApprovalProposal,
  supersedesCandidateId?: string,
): Promise<DurableProposalResult | null> {
  if (!stored.externalRef) return null;
  try {
    const response = await fetch(`${BASE.replace(/\/$/, '')}/api/external-session-proposals`, {
      method: 'POST',
      headers: {
        'content-type': 'application/json',
        ...(API_TOKEN ? { authorization: `Bearer ${API_TOKEN}` } : {}),
      },
      body: JSON.stringify({
        externalRef: stored.externalRef,
        candidateId: stored.candidateId,
        proposal: stored.proposal,
        proposalContext: {
          taskFingerprint: stored.fingerprint,
          seqFirst: stored.seqFirst,
          seqLastExclusive: stored.seqLastExclusive,
          assessmentFingerprint: stored.boundAssessment.fingerprint,
          assessmentVersion: stored.boundAssessment.version,
          ...(supersedesCandidateId === undefined ? {} : { supersedesCandidateId }),
        },
        ...(stored.artifact === undefined ? {} : { artifact: stored.artifact }),
      }),
      signal: AbortSignal.timeout(10_000),
    });
    if (response.status !== 201) return null;
    const value: unknown = await response.json();
    if (!isRecord(value) || value.candidateId !== stored.candidateId ||
        typeof value.proposalVersion !== 'number' || !Number.isInteger(value.proposalVersion) ||
        typeof value.decision !== 'string') return null;
    return { candidateId: stored.candidateId, proposalVersion: value.proposalVersion, decision: value.decision };
  } catch {
    return null;
  }
}

async function markExternalProposalPresented(stored: StoredApprovalProposal): Promise<boolean> {
  if (!stored.externalRef || stored.proposalVersion === undefined) return false;
  try {
    const response = await fetch(
      `${BASE.replace(/\/$/, '')}/api/external-session-proposals/${encodeURIComponent(stored.candidateId)}/presented`,
      {
        method: 'POST',
        headers: {
          'content-type': 'application/json',
          ...(API_TOKEN ? { authorization: `Bearer ${API_TOKEN}` } : {}),
        },
        body: JSON.stringify({ externalRef: stored.externalRef, proposalVersion: stored.proposalVersion }),
        signal: AbortSignal.timeout(10_000),
      },
    );
    return response.status === 204;
  } catch {
    return false;
  }
}

function parseDurableProposal(value: unknown): StoredApprovalProposal | null {
  if (!isRecord(value) || value.decision !== 'pending' || typeof value.externalRef !== 'string' ||
      typeof value.candidateId !== 'string' || !/^[a-f0-9]{64}$/i.test(value.candidateId) ||
      typeof value.proposalVersion !== 'number' || !Number.isInteger(value.proposalVersion) ||
      !isRecord(value.proposal) || !isRecord(value.proposalContext)) return null;
  const context = value.proposalContext;
  if (typeof context.taskFingerprint !== 'string' || !/^[a-f0-9]{64}$/i.test(context.taskFingerprint) ||
      typeof context.seqFirst !== 'number' || typeof context.seqLastExclusive !== 'number' ||
      typeof context.assessmentFingerprint !== 'string' || typeof context.assessmentVersion !== 'number') return null;
  const artifact = isRecord(context.artifact) && typeof context.artifact.topicId === 'string' &&
      typeof context.artifact.artifactId === 'string' && Array.isArray(context.artifact.sourceRecordIds) &&
      typeof context.artifact.sourceFingerprint === 'string' && typeof context.artifact.documentHash === 'string' &&
      typeof context.artifact.artifactVersion === 'number'
    ? context.artifact as StoredApprovalProposal['artifact']
    : undefined;
  return {
    fingerprint: context.taskFingerprint,
    candidateId: value.candidateId,
    atlasSessionId: '',
    externalRef: value.externalRef,
    proposalVersion: value.proposalVersion,
    seqFirst: context.seqFirst,
    seqLastExclusive: context.seqLastExclusive,
    proposal: value.proposal,
    ...(artifact === undefined ? {} : { artifact }),
    boundAssessment: { fingerprint: context.assessmentFingerprint, version: context.assessmentVersion },
  };
}

async function restorePendingProposal(collector: NativeSessionCollector, ses: string): Promise<boolean> {
  if (collector.pendingApproval(ses) !== null) return true;
  try {
    const response = await fetch(
      `${BASE.replace(/\/$/, '')}/api/external-session-proposals/${encodeURIComponent(ses)}`,
      { headers: API_TOKEN ? { authorization: `Bearer ${API_TOKEN}` } : {}, signal: AbortSignal.timeout(10_000) },
    );
    if (!response.ok) return false;
    const value: unknown = await response.json();
    if (!Array.isArray(value)) return false;
    for (const row of value) {
      const proposal = parseDurableProposal(row);
      if (proposal && collector.restoreApprovalProposal(ses, proposal)) return true;
    }
    return true;
  } catch {
    return false;
  }
}

type NativeQuestionSelection =
  | { kind: 'yes' }
  | { kind: 'no' }
  | { kind: 'custom'; text: string };

const APPROVAL_YES_OPTION = 'Yes — Attempt to save this entry.';
const APPROVAL_NO_OPTION = 'No — Do not save anything.';
const APPROVAL_QUESTION = 'Would you like Memory Atlas to save this summary?';
const REVISED_PROPOSAL_MARKER = 'MEMORY_ATLAS_REVISED_PROPOSAL\n';

/** Match the full proposal shown in OpenCode before interpreting its answer. */
function isNativeProposalQuestion(value: unknown, stored: StoredApprovalProposal): boolean {
  if (!isRecord(value) || !Array.isArray(value.questions) || value.questions.length !== 1) return false;
  const question = value.questions[0];
  if (!isRecord(question) || !isRecord(stored.proposal)) return false;
  const title = stored.proposal.title;
  const summary = stored.proposal.summary;
  const text = question.question;
  if (typeof title !== 'string' || typeof summary !== 'string' || typeof text !== 'string') return false;
  const expectedText = `Proposed Memory Atlas entry — "${title}"\n\n${summary}\n\n${APPROVAL_QUESTION}`;
  if (text !== expectedText) return false;
  if (!Array.isArray(question.options) || question.options.length !== 2) return false;
  const labels = question.options.map((option) => isRecord(option) ? option.label : undefined);
  return labels[0] === APPROVAL_YES_OPTION && labels[1] === APPROVAL_NO_OPTION;
}

/** Read OpenCode 1.19's question-tool answer metadata without trusting its shape. */
function nativeQuestionSelection(metadata: unknown): NativeQuestionSelection | null {
  if (!isRecord(metadata) || !Array.isArray(metadata.answers)) return null;
  const answers = metadata.answers[0];
  if (!Array.isArray(answers) || answers.length !== 1 || typeof answers[0] !== 'string') return null;
  const answer = answers[0];
  if (answer === APPROVAL_YES_OPTION) return { kind: 'yes' };
  if (answer === APPROVAL_NO_OPTION) return { kind: 'no' };
  return answer.trim().length > 0 ? { kind: 'custom', text: answer } : null;
}

function parseNativeProposalRevision(value: unknown): { title: string; summary: string; content: string } | null {
  if (!isRecord(value) || !Array.isArray(value.questions) || value.questions.length !== 1 ||
      !isRecord(value.questions[0]) || typeof value.questions[0].question !== 'string') return null;
  const text = value.questions[0].question as string;
  if (!text.startsWith(REVISED_PROPOSAL_MARKER)) return null;
  let parsed: unknown;
  try {
    parsed = JSON.parse(text.slice(REVISED_PROPOSAL_MARKER.length));
  } catch {
    return null;
  }
  if (!isRecord(parsed) || Object.keys(parsed).sort().join(',') !== 'content,summary,title' ||
      typeof parsed.title !== 'string' || typeof parsed.summary !== 'string' || typeof parsed.content !== 'string') return null;
  const title = parsed.title.trim();
  const summary = parsed.summary.trim();
  const content = parsed.content.trim();
  if (title.length === 0 || title.length > 300 || summary.length === 0 || summary.length > 100_000 ||
      content.length === 0 || content.length > 100_000) return null;
  return { title, summary, content };
}

/** Stable identity for the exact candidate content shown for approval. */
function proposalVersionId(externalRef: string | undefined, sessionID: string, proposal: Record<string, unknown>): string {
  return createHash('sha256').update(JSON.stringify({
    sourceIdentity: externalRef ?? sessionID,
    title: proposal.title,
    summary: proposal.summary,
    content: proposal.content,
    scope: proposal.scope,
    projectId: proposal.projectId,
  })).digest('hex');
}

function formatNativeProposalQuestion(title: string, summary: string): string {
  return `Proposed Memory Atlas entry — "${title}"\n\n${summary}\n\n${APPROVAL_QUESTION}`;
}

function appendApprovalResult(
  input: { sessionID: string; messageID?: string },
  output: { parts: PartLike[] },
  result: string,
): boolean {
  const messageID = input.messageID ?? output.parts.find((part) => typeof part.messageID === 'string')?.messageID;
  if (messageID === undefined) return false;
  output.parts.push({
    id: `prt_${generateUuid7().replaceAll('-', '')}`,
    sessionID: input.sessionID,
    messageID,
    type: 'text',
    synthetic: true,
    text: buildApprovalResultPrompt(result),
  });
  return true;
}

/**
 * PHASE 16 STAGE 3H: posts an explicitly human-approved decision to the
 * EXISTING governed endpoint. Approvals carry the prepared advisory proposal
 * (+ artifact when produced); reject/defer carry no proposal and create no
 * Memory. Actor is always 'human': this function only runs after the
 * collector observed the literal human command, and the server re-enforces
 * the human-only rule. Returns conflict distinctly so the caller can retire
 * the approval instead of looping retries.
 */
async function postConversationalDecision(
  baseUrl: string,
  atlasSessionId: string,
  stored: StoredApprovalProposal,
  verb: ApprovalVerb,
  note: string,
): Promise<DecisionPostOutcome> {
  const body = verb === 'approve'
    ? {
      candidateId: stored.candidateId,
      decision: 'approved',
      actor: 'human',
      note,
      proposal: stored.proposal,
      ...(stored.proposalVersion === undefined ? {} : { proposalVersion: stored.proposalVersion }),
      ...(stored.artifact === undefined ? {} : { artifact: stored.artifact }),
    }
    : {
      candidateId: stored.candidateId,
      decision: verb === 'reject' ? 'rejected' : 'deferred',
      ...(stored.proposalVersion === undefined ? {} : { proposalVersion: stored.proposalVersion }),
      actor: 'human',
      note,
    };
  const postOnce = async (): Promise<DecisionPostOutcome> => {
   try {
    const externalRef = stored.externalRef;
    const url = externalRef === undefined
      ? `${baseUrl.replace(/\/$/, '')}/api/sessions/${atlasSessionId}/decisions`
      : `${baseUrl.replace(/\/$/, '')}/api/external-session-decisions`;
    const requestBody = externalRef === undefined ? body : { ...body, externalRef };
    const response = await fetch(url, {
      method: 'POST',
      headers: {
        'content-type': 'application/json',
        ...(API_TOKEN ? { authorization: `Bearer ${API_TOKEN}` } : {}),
      },
      body: JSON.stringify(requestBody),
      signal: AbortSignal.timeout(10_000),
    });
    if (response.status === 201) {
      let payload: unknown;
      try {
        payload = await response.json();
      } catch {
        return { ok: false, reason: 'malformed-confirmation' };
      }
      if (!isRecord(payload) || !isRecord(payload.decision)) {
        return { ok: false, reason: 'malformed-confirmation' };
      }
      const decision = payload.decision;
      const expectedDecision = verb === 'approve' ? 'approved' : verb === 'reject' ? 'rejected' : 'deferred';
      if (decision.decision !== expectedDecision || decision.candidateId !== stored.candidateId ||
          decision.actor !== 'human' || typeof decision.id !== 'string' || decision.id.length === 0 ||
          (stored.proposalVersion !== undefined && decision.proposalVersion !== stored.proposalVersion) ||
          (externalRef !== undefined && decision.externalRef !== externalRef)) {
        return { ok: false, reason: 'confirmation-mismatch' };
      }
      if (verb === 'approve') {
        const proposedMemoryId = stored.proposal.id;
        if (typeof proposedMemoryId !== 'string' || proposedMemoryId.length === 0) {
          return { ok: false, reason: 'proposal-memory-id-missing' };
        }
        if (!isRecord(payload.memory) || payload.memory.id !== stored.proposal.id ||
            payload.memory.status !== 'active' || decision.memoryId !== stored.proposal.id ||
            payload.memory.title !== stored.proposal.title ||
            payload.memory.summary !== stored.proposal.summary ||
            payload.memory.content !== stored.proposal.content) {
          return { ok: false, reason: 'memory-not-confirmed' };
        }
        if (externalRef !== undefined) {
          const sources = payload.memory.sources;
          if (!Array.isArray(sources) || !sources.some((source) =>
            isRecord(source) && source.kind === 'external' && source.externalRef === externalRef)) {
            return { ok: false, reason: 'provenance-not-confirmed' };
          }
        }
        return { ok: true, decisionId: decision.id, memoryId: proposedMemoryId };
      }
      if (payload.memory !== undefined && payload.memory !== null) {
        return { ok: false, reason: 'unexpected-memory-result' };
      }
      return { ok: true, decisionId: decision.id };
    }
    if (response.status === 409) return { ok: false, reason: 'conflict' };
    return { ok: false, reason: `http-${response.status}` };
  } catch {
    return { ok: false, reason: 'unavailable' };
   }
  };
  const first = await postOnce();
  const retryUnknownOutcome = !first.ok && (
    first.reason === 'unavailable' || first.reason === 'malformed-confirmation' ||
    /^http-5\d\d$/.test(first.reason)
  );
  if (retryUnknownOutcome) {
    log(`decision outcome uncertain; reconciling by idempotent retry candidate=${stored.candidateId.slice(0, 12)}`);
    return postOnce();
  }
  return first;
}

/** Automatically analyze completed-looking task slices without persisting transcripts. */
async function executeTransientTaskWork(
  collector: NativeSessionCollector,
  ses: string,
  attempted: Set<string>,
): Promise<void> {
  for (const candidate of collector.candidatesFor(ses)) {
    if (candidate.reportedOutcome !== 'completed-like' && !candidate.explicit) continue;
    const key = `${ses}:${candidate.fingerprint}`;
    if (attempted.has(key)) continue;
    const slice = collector.buildTransientSlice(ses, candidate.seqFirst, candidate.seqLastExclusive);
    if (slice === null) continue;
    attempted.add(key);
    const tag = `fp=${candidate.fingerprint.slice(0, 12)} range=[${candidate.seqFirst}, ${candidate.seqLastExclusive})`;
    const response = await understandTransientOnce(BASE, slice);
    if (!response.ok) {
      log(`temporary understanding unavailable ${tag} reason=${response.reason} ses=${ses}`);
      continue;
    }
    const local = collector.buildIngestionPayload(ses);
    if (local === null) continue;
    log(`temporary understanding ready ${tag} topics=${response.outcome.topics.length} ses=${ses}`);
    const externalRef = `opencode://session/${encodeURIComponent(ses)}/task/${candidate.seqFirst}-${candidate.seqLastExclusive}`;
    const externalCandidateId = createHash('sha256').update(externalRef).digest('hex');
    await registerApprovalProposal(
      collector,
      ses,
      local.sessionId,
      null,
      candidate,
      response.outcome,
      externalRef,
      externalCandidateId,
    );
  }
}

/**
 * PHASE 16 STAGE 3H: prepares one pending conversational approval from a
 * freshly understood task range. Reuses the existing transient pipeline
 * (range understanding -> deterministic composer -> in-memory pending state);
 * creates no Memory and performs no governed write. At most one pending
 * approval per session; extras are refused and stay on the Archive path.
 * All logs are metadata-only (fingerprints, counts, ranges).
 *
 * `understanding` is the SINGLE response already fetched for this candidate by
 * the caller: this function performs no provider call of its own, so one
 * preparation can never double the model cost.
 */
async function registerApprovalProposal(
  collector: NativeSessionCollector,
  ses: string,
  atlasId: string,
  projectId: string | null,
  candidate: { fingerprint: string; seqFirst: number; seqLastExclusive: number },
  understanding: RangeUnderstandingOutcome,
  externalRef: string,
  externalCandidateId: string,
  supersedesCandidateId?: string,
): Promise<void> {
  const tag = `fp=${candidate.fingerprint.slice(0, 12)} range=[${candidate.seqFirst}, ${candidate.seqLastExclusive})`;
  const assessed = [...collector.assessmentsFor(ses)].reverse()
    .find((entry) => entry.seqFirst === candidate.seqFirst);
  if (assessed === undefined) {
    log(`task approval skipped ${tag} ses=${ses} (no live task assessment)`);
    return;
  }
  // An approval already pending means one is all this session may hold. Refuse
  // before composing anything, so a repeated boundary cannot queue silently.
  if (collector.pendingApproval(ses) !== null) {
    log(`task approval skipped ${tag} ses=${ses} (another approval pending)`);
    return;
  }
  if (understanding.topics.length === 0) {
    log(`task approval skipped ${tag} ses=${ses} (no advisory topics)`);
    return;
  }
  const stamp = new Date().toISOString();
  for (const topic of understanding.topics) {
    const composed = composeApprovalProposal(
      topic,
      { sessionId: atlasId, projectId, candidateId: externalCandidateId },
      generateUuid7,
      () => stamp,
    );
    if (composed === null) continue;
    const proposal = {
      ...composed.proposal,
      sources: (composed.proposal.sources as Array<Record<string, unknown>>).map((source) => ({
        ...source,
        kind: 'external',
        externalRef,
        sessionId: undefined,
        recordId: undefined,
      })),
    };
    const versionedCandidateId = proposalVersionId(externalRef, ses, proposal);
    let stored: StoredApprovalProposal = {
      fingerprint: candidate.fingerprint,
      candidateId: versionedCandidateId,
      atlasSessionId: atlasId,
      externalRef,
      seqFirst: candidate.seqFirst,
      seqLastExclusive: candidate.seqLastExclusive,
      proposal,
      boundAssessment: { fingerprint: assessed.fingerprint, version: assessed.version },
    };
    const durable = await persistExternalProposal(stored, supersedesCandidateId);
    if (durable === null || durable.decision !== 'pending') {
      log(`task approval not shown ${tag} ses=${ses} (durable proposal registration unavailable)`);
      return;
    }
    stored = { ...stored, proposalVersion: durable.proposalVersion };
    if (collector.noteApprovalProposal(ses, stored)) {
      log(`task approval pending ${tag} topics=${understanding.topics.length} ses=${ses}; ` +
        `waiting for the assistant to present a question to the developer`);
      return;
    }
    log(`task approval skipped ${tag} ses=${ses} (another approval pending)`);
    return;
  }
  log(`task approval skipped ${tag} ses=${ses} (no composable topic)`);
}

/**
 * PHASE 16 STAGE 3H: settles one requested conversational approval. Takes
 * the prepared advisory proposal, POSTs it to the existing human-governed
 * decision endpoint (approval only — reject/defer carry no proposal and
 * create no Memory), and finishes the approval with the outcome. Transport
 * failures keep the approval pending for explicit retry; governance
 * conflicts retire it (re-review in Archive) instead of looping retries.
 * All logs are metadata-only.
 */
async function settleConversationalApproval(
  collector: NativeSessionCollector,
  ses: string,
  fingerprint: string,
  verb: ApprovalVerb,
): Promise<string> {
  const tag = `fp=${fingerprint.slice(0, 12)}`;
  const stored = collector.takeApprovalProposal(ses, fingerprint);
  if (stored === null) {
    log(`task approval failed ${tag} ses=${ses} (prepared proposal unavailable)`);
    return 'The approved proposal was unavailable to the save handler. No save was confirmed; ask the user to review the proposal in Memory Atlas.';
  }
  // Advisory transparency: flag when work continued past the approved range.
  // The frozen range stays exactly what was proposed (split semantics), so an
  // explicit approval still scopes correctly — but the human act is recorded
  // with the follow-up noted, and the log calls it out.
  const newerSpans = collector.assessmentsFor(ses)
    .filter((entry) => entry.seqFirst >= stored.seqLastExclusive).length;
  const note = `conversational ${verb} ${tag} range=[${stored.seqFirst}, ${stored.seqLastExclusive}) ` +
    `assessment=v${stored.boundAssessment.version}` +
    (newerSpans > 0 ? `; ${newerSpans} newer span(s) observed after proposal` : '');
  if (newerSpans > 0) {
    log(`task approval note ${tag} verb=${verb} ses=${ses} (${newerSpans} newer span(s) after proposal)`);
  }
  log(`decision.submit.started candidate=${stored.candidateId.slice(0, 12)} version=${stored.proposalVersion ?? 0} verb=${verb}`);
  const posted = await postConversationalDecision(BASE, stored.atlasSessionId, stored, verb, note);
  log(`decision.submit.result candidate=${stored.candidateId.slice(0, 12)} version=${stored.proposalVersion ?? 0} ` +
    `verb=${verb} outcome=${posted.ok ? 'verified' : posted.reason}`);
  if (!posted.ok && posted.reason === 'conflict') {
    collector.markApprovalStale(fingerprint, ses, 'governance-conflict: decision endpoint refused; re-review in Archive');
    log(`task approval conflict ${tag} verb=${verb} ses=${ses}; re-review in Archive`);
    return 'Memory Atlas rejected the decision because the proposal conflicts with current governance state. No save was confirmed; the user must re-review it in the Archive.';
  }
  const finished = collector.finishApproval(ses, fingerprint, verb, posted.ok, posted.ok ? undefined : posted.reason);
  if (finished === 'decided' && posted.ok) {
    log(`task approval settled ${tag} verb=${verb} ses=${ses}`);
    if (verb === 'approve') {
      return `Memory Atlas confirmed the database save (HTTP 201). Memory ID: ${posted.memoryId}; decision ID: ${posted.decisionId}.`;
    }
    return verb === 'reject'
      ? `Memory Atlas confirmed the rejection (HTTP 201). Decision ID: ${posted.decisionId}. No memory was saved.`
      : `Memory Atlas confirmed the deferral (HTTP 201). Decision ID: ${posted.decisionId}. No memory was saved.`;
  } else if (finished === 'stale') {
    log(`task approval stale ${tag} verb=${verb} ses=${ses}; task moved during the write, re-review in Archive`);
    if (!posted.ok) {
      return 'The proposal became stale while Memory Atlas was processing the decision. The save is unconfirmed; review the proposal in the Archive before retrying.';
    }
    return verb === 'approve'
      ? `Memory Atlas confirmed the database save (HTTP 201). Memory ID: ${posted.memoryId}; decision ID: ${posted.decisionId}. The task changed during the write; tell the user and recommend reviewing the saved memory in the Archive.`
      : `The decision endpoint accepted ${verb}, but the task changed during the write. Report this state and direct the user to review the Archive.`;
  } else if (finished === 'kept-pending') {
    log(`task approval retryable ${tag} verb=${verb} ses=${ses} reason=${posted.ok ? 'unknown' : posted.reason}`);
    return `Memory Atlas could not confirm the decision (${posted.ok ? 'approval state unavailable' : posted.reason}). Do not claim it was saved or that it definitely was not saved. The decision remains pending for retry.`;
  } else {
    log(`task approval failed ${tag} verb=${verb} ses=${ses} (approval unknown; review in Archive)`);
    return 'Memory Atlas could not confirm the decision outcome. Do not claim it was saved or that it definitely was not saved; direct the user to check the Archive.';
  }
}

async function finalize(
  collector: NativeSessionCollector,
  ses: string,
  attempted: Set<string>,
): Promise<void> {
  if (collector.isFinalized(ses)) return;
  collector.closeExchange(ses);
  await executeTransientTaskWork(collector, ses, attempted);
  collector.markFinalized(ses);
  log(`OpenCode session closed; only approved topic summaries may be retained ses=${ses}`);
}

/** RAW user text of the LAST user message in the outgoing list. */
function lastUserText(messages: OutMessage[]): { index: number; text: string } | null {
  for (let index = messages.length - 1; index >= 0; index -= 1) {
    const entry = messages[index];
    if (entry.info?.role !== 'user') continue;
    const text = entry.parts
      .filter((part) => part.type === 'text' && part.synthetic !== true)
      .map((part) => part.text ?? '')
      .join('');
    return { index, text };
  }
  return null;
}

export const MemoryAtlasPlugin = async (context?: OpenCodePluginContext): Promise<{
  dispose?: () => Promise<void>;
  event?: (input: EventEnvelope) => Promise<void>;
  'chat.message'?: (input: { sessionID: string; messageID?: string }, output: { parts: PartLike[] }) => Promise<void>;
  'experimental.chat.system.transform'?: (
    input: { sessionID?: string },
    output: { system: string[] },
  ) => Promise<void>;
  'experimental.chat.messages.transform'?: (
    input: Record<string, never>,
    output: { messages: OutMessage[] },
  ) => Promise<void>;
  'tool.definition'?: (
    input: { toolID: string },
    output: { description: string; parameters: unknown },
  ) => Promise<void>;
  'tool.execute.before'?: (
    input: { tool: string; sessionID: string; callID: string },
    output: { args: unknown },
  ) => Promise<void>;
  'tool.execute.after'?: (
    input: { tool: string; sessionID: string; callID: string; args: unknown },
    output: { title: string; output: string; metadata: unknown },
  ) => Promise<void>;
  tool?: Record<string, AgentProposalTool>;
}> => {
  const collector = new NativeSessionCollector();
  const attemptedUnderstanding = new Set<string>();
  // OpenCode dispatches event hooks without awaiting them. Keep the idle-time
  // proposal preparation visible to chat.message so a fast approval cannot
  // race ahead of the proposal it is approving.
  const transientWork = new Map<string, Promise<void>>();
  const approvalResultFallbacks = new Map<string, string>();
  const settledApprovalSessions = new Set<string>();
  const approvalInFlight = new Set<string>();
  const recoveryChecked = new Set<string>();
  const verifiedQuestionCalls = new Set<string>();
  const revisionRequests = new Map<string, string>();
  let lastPromptSession: string | null = null; // transform fires immediately after chat.message
  const app = context?.client?.app;
  writeLog = app
    ? (line) => { void app.log({ body: { service: 'memory-atlas', level: 'info', message: line } }).catch(() => undefined); }
    : () => undefined;
  log(`plugin.initialized apiOrigin=${safeApiOrigin(BASE)} tokenConfigured=${API_TOKEN !== undefined} ` +
    `mode=${MODE} hooks=chat,events,question-tools proposalTool=memory_atlas_propose`);

  const stageAgentProposal = async (
    sessionID: string,
    proposalInput: { title: string; summary: string; content: string },
  ): Promise<string> => {
    log('proposal.stage.started source=agent-tool');
    if (!recoveryChecked.has(sessionID)) {
      await restorePendingProposal(collector, sessionID);
      recoveryChecked.add(sessionID);
    }
    const pending = collector.pendingApproval(sessionID);
    if (pending !== null) {
      const existing = collector.takeApprovalProposal(sessionID, pending.fingerprint);
      log(`proposal.stage.reused status=pending candidate=${existing?.candidateId.slice(0, 12) ?? 'unknown'}`);
      return JSON.stringify({
        status: 'pending',
        candidateId: existing?.candidateId,
        proposalVersion: existing?.proposalVersion,
        title: existing?.proposal.title,
        nextAction: 'Present this exact proposal with OpenCode\'s native question tool. Do not save before Yes.',
      });
    }

    const candidates = collector.candidatesFor(sessionID);
    const assessments = collector.assessmentsFor(sessionID);
    const candidate = [...candidates].reverse().find((entry) => {
      if (entry.reportedOutcome !== 'completed-like' && !entry.explicit) return false;
      const assessed = [...assessments].reverse().find((item) => item.seqFirst === entry.seqFirst);
      return assessed?.state === 'completion_candidate';
    });
    const assessed = candidate === undefined
      ? undefined
      : [...assessments].reverse().find((item) => item.seqFirst === candidate.seqFirst);
    const built = collector.buildIngestionPayload(sessionID);
    if (candidate === undefined || assessed === undefined || built === null) {
      if (collector.hasOpenExchange(sessionID) && collector.hasExplicitMemorySaveRequest(sessionID)) {
        log(`proposal.stage.refused reason=explicit-save-request-open-exchange ses=${sessionID}`);
        return JSON.stringify({
          status: 'unavailable',
          reason: 'explicit-save-request-open-exchange',
          guidance: 'The user\'s save request is inside the currently open exchange, so no eligible task candidate ' +
            'exists yet: explicit-memory-request candidates are minted only when an exchange closes successfully ' +
            '(typically on session.idle after this reply is captured); a close superseded by a newer prompt or ' +
            'marking an error produces no candidate. Finish this turn and let the exchange close, then retry this ' +
            'tool, or present the pending proposal next turn if automatic preparation succeeded. If a pending ' +
            'proposal appears, it still requires the native question tool and an explicit Yes. ' +
            'Nothing was staged and no proposal, memory, or decision was written.',
          nextAction: 'Complete the current turn first; retry memory_atlas_propose after the exchange closes successfully.',
        });
      }
      log('proposal.stage.refused reason=no-completed-task-candidate');
      return JSON.stringify({ status: 'unavailable', reason: 'no-completed-task-candidate' });
    }
    const evidence = built.payload.records.filter((record) =>
      record.sequence >= candidate.seqFirst && record.sequence < candidate.seqLastExclusive);
    if (evidence.length === 0) {
      log('proposal.stage.refused reason=no-task-evidence');
      return JSON.stringify({ status: 'unavailable', reason: 'no-task-evidence' });
    }
    const externalRef = `opencode://session/${encodeURIComponent(sessionID)}/task/${candidate.seqFirst}-${candidate.seqLastExclusive}`;
    const draft = composeApprovalProposal({
      title: proposalInput.title,
      summary: proposalInput.summary,
      document: proposalInput.content,
      confidence: 0.75,
      supportingRecordIds: evidence.map((record) => record.id),
      firstSupportingRecordAt: evidence[0].occurredAt,
    }, { sessionId: built.sessionId, projectId: null, candidateId: candidate.fingerprint }, generateUuid7,
    () => new Date().toISOString());
    if (draft === null) {
      log('proposal.stage.refused reason=invalid-draft');
      return JSON.stringify({ status: 'unavailable', reason: 'invalid-draft' });
    }
    const proposal = {
      ...draft.proposal,
      sources: (draft.proposal.sources as Array<Record<string, unknown>>).map((source) => ({
        ...source,
        kind: 'external',
        externalRef,
        sessionId: undefined,
        recordId: undefined,
      })),
    };
    const candidateId = proposalVersionId(externalRef, sessionID, proposal);
    let stored: StoredApprovalProposal = {
      fingerprint: candidate.fingerprint,
      candidateId,
      atlasSessionId: built.sessionId,
      externalRef,
      seqFirst: candidate.seqFirst,
      seqLastExclusive: candidate.seqLastExclusive,
      proposal,
      boundAssessment: { fingerprint: assessed.fingerprint, version: assessed.version },
    };
    const durable = await persistExternalProposal(stored);
    if (durable === null || durable.decision !== 'pending') {
      log('proposal.stage.failed reason=backend-registration-unavailable');
      return JSON.stringify({ status: 'unavailable', reason: 'backend-registration-unavailable' });
    }
    stored = { ...stored, proposalVersion: durable.proposalVersion };
    const registered = collector.noteApprovalProposal(sessionID, stored) ||
      collector.restoreApprovalProposal(sessionID, stored);
    if (!registered) {
      log(`proposal.stage.failed reason=local-binding-unavailable candidate=${candidateId.slice(0, 12)}`);
      return JSON.stringify({ status: 'pending-recovery-required', candidateId, proposalVersion: durable.proposalVersion });
    }
    log(`proposal.stage.registered status=pending candidate=${candidateId.slice(0, 12)} version=${durable.proposalVersion}`);
    return JSON.stringify({
      status: 'pending',
      candidateId,
      proposalVersion: durable.proposalVersion,
      title: proposalInput.title,
      nextAction: 'Present this exact proposal with OpenCode\'s native question tool. Do not save before Yes.',
    });
  };

  return {
    tool: {
      memory_atlas_propose: {
        description: 'Stage a concise Memory Atlas proposal for a completed, reusable task topic. This creates only a durable pending proposal; it never approves or saves a Memory. After a pending result, show the exact title and summary with OpenCode’s native question tool and require an explicit Yes.',
        args: {
          title: z.string().trim().min(1).max(300).describe('Short title for the reusable implementation insight.'),
          summary: z.string().trim().min(1).max(5000).describe('Concise summary to review in the native approval question.'),
          content: z.string().trim().min(1).max(20000).describe('Reusable technical guidance. Do not include credentials, secrets, or raw transcript text.'),
        },
        async execute(args, toolContext) {
          return stageAgentProposal(toolContext.sessionID, args);
        },
      },
    },
    'chat.message': async (input, output) => {
      let ownsApprovalInFlight = false;
      try {
        approvalResultFallbacks.delete(input.sessionID);
        const rawPrompt = output.parts
          .filter((part) => part.type === 'text' && part.synthetic !== true)
          .map((part) => part.text ?? '')
          .join('')
          .trim();
        if (!recoveryChecked.has(input.sessionID) && await restorePendingProposal(collector, input.sessionID)) {
          recoveryChecked.add(input.sessionID);
        }
        const naturalReply = isNaturalApprovalReply(rawPrompt);
        const affirmativeReply = isNaturalApprovalAffirmativeReply(rawPrompt);
        if (affirmativeReply && settledApprovalSessions.has(input.sessionID) &&
            collector.pendingApproval(input.sessionID) === null) {
          const notice = 'Memory Atlas already confirmed the approved save for this exchange. This repeated reply did not submit another decision.';
          appendApprovalResult(input, output, notice);
          showToast(context, 'This save was already confirmed; no duplicate decision was sent.', 'info');
          return;
        }
        if (affirmativeReply && approvalInFlight.has(input.sessionID)) {
          appendApprovalResult(input, output, 'A Memory Atlas approval is already processing for this exchange. This repeated reply did not submit another decision.');
          showToast(context, 'Approval is already processing. Wait for the result.', 'info');
          return;
        }
        if (affirmativeReply) {
          approvalInFlight.add(input.sessionID);
          ownsApprovalInFlight = true;
          showToast(context, 'Checking the approved proposal with Memory Atlas…', 'info');
        }
        const preparation = naturalReply
          ? transientWork.get(input.sessionID)
          : undefined;
        if (preparation !== undefined) await preparation;
        let explicitRetryCandidate = collector.takeExplicitSaveQuestionCandidate(input.sessionID);
        if (affirmativeReply && explicitRetryCandidate !== null &&
            collector.pendingApproval(input.sessionID) === null) {
          // The assistant already asked the exact save question, but the first
          // transient preview may have failed or returned no proposal. Retry
          // once on the user's immediate yes before deciding. The response is
          // still bounded to the original explicit-save exchange.
          attemptedUnderstanding.delete(`${input.sessionID}:${explicitRetryCandidate.fingerprint}`);
          const retry = executeTransientTaskWork(collector, input.sessionID, attemptedUnderstanding);
          transientWork.set(input.sessionID, retry);
          try {
            await retry;
          } finally {
            if (transientWork.get(input.sessionID) === retry) transientWork.delete(input.sessionID);
          }
          const pending = collector.pendingApproval(input.sessionID);
          if (pending !== null) {
            collector.markProposalPromptPresented(input.sessionID, pending.fingerprint);
          }
        }
        const outcome = collector.observeUserPrompt(input.sessionID, output.parts);
        lastPromptSession = input.sessionID;
        log(`prompt observed ses=${input.sessionID}`);
        // PHASE 16 STAGE 2C: strict /atlas command outcomes, metadata only.
        // Ordinary prompts report not-a-command and flow through unchanged.
        logCommandOutcome(input.sessionID, outcome);
        if (affirmativeReply && !(outcome.acted && outcome.action === 'approval-requested') &&
            (preparation !== undefined || explicitRetryCandidate !== null)) {
          const notice = 'Memory Atlas could not prepare or verify a pending proposal after retrying the explicit save request. No decision was submitted and no save is confirmed.';
          if (!appendApprovalResult(input, output, notice)) {
            approvalResultFallbacks.set(input.sessionID, notice);
          }
        }
        // STAGE 3H: an approval-requested effect performs the governed write
        // against the existing decision endpoint, then reports back so the
        // engine can decide terminal state with a re-verified assessment.
        if (outcome.acted && outcome.action === 'approval-requested') {
          showToast(context, 'Submitting your approval and waiting for database confirmation…', 'info');
          const notice = await settleConversationalApproval(
            collector,
            input.sessionID,
            outcome.fingerprint,
            outcome.verb,
          );
          if (!appendApprovalResult(input, output, notice)) {
            approvalResultFallbacks.set(input.sessionID, notice);
            log(`approval result not injected: incoming message ID unavailable ses=${input.sessionID}`);
          }
          if (notice.includes('confirmed the database save (HTTP 201)')) {
            settledApprovalSessions.add(input.sessionID);
            showToast(context, 'Memory saved and verified in Memory Atlas.', 'success');
          } else {
            showToast(context, 'Memory Atlas did not return a verified save confirmation. Check the reply for status.', 'warning');
          }
        }
      } catch (error) {
        log(`observe skipped: ${error instanceof Error ? error.message : String(error)}`);
      } finally {
        if (ownsApprovalInFlight) approvalInFlight.delete(input.sessionID);
      }
    },

    /**
     * PHASE 16 STAGE 3H: static behavioral instruction for conversational
     * approval. Appends one fixed advisory text (no conversation content, no
     * identifiers); never replaces existing system content. Best-effort: a
     * failure here must never break the turn.
     */
    'experimental.chat.system.transform': async (input, output) => {
      try {
        if (Array.isArray(output.system)) {
          const ses = input.sessionID;
          const pending = ses ? collector.pendingApproval(ses) : null;
          const stored = pending && ses ? collector.takeApprovalProposal(ses, pending.fingerprint) : null;
          const title = typeof stored?.proposal.title === 'string' ? stored.proposal.title : undefined;
          const summary = typeof stored?.proposal.summary === 'string' ? stored.proposal.summary : undefined;
          output.system.push(title && summary
            ? buildPendingProposalPrompt({ title, summary })
            : ses && collector.hasExplicitMemorySaveRequest(ses)
              ? `${buildApprovalSystemPrompt()}\n\n${buildExplicitSaveRequestPrompt()}`
              : buildApprovalSystemPrompt());
          const approvalFallback = ses ? approvalResultFallbacks.get(ses) : undefined;
          if (approvalFallback !== undefined && ses !== undefined) {
            output.system.push(buildApprovalResultPrompt(approvalFallback));
            approvalResultFallbacks.delete(ses);
          }
          output.system.push(buildReferenceContextSystemPrompt());
        }
      } catch (error) {
        log(`system instruction skipped: ${error instanceof Error ? error.message : String(error)}`);
      }
    },

    'experimental.chat.messages.transform': async (_input, output) => {
      const ses = lastPromptSession;
      if (!ses || collector.isFinalized(ses)) return;
      const target = lastUserText(output.messages);
      if (!target || target.text.trim().length === 0) return;

      let contextPackage = null;
      let compileFailure: string | null = null;
      try {
        const outcome = await fetchCompilePackage(BASE, target.text.trim(), TIMEOUT_MS, undefined, true, API_TOKEN, false);
        if (outcome.kind === 'ok') contextPackage = outcome.package;
        else compileFailure = outcome.reason;
      } catch (error) {
        compileFailure = error instanceof Error ? error.message : String(error);
      }

      let planned;
      try {
        planned = planReferenceInjection({ userPrompt: target.text, contextPackage, mode: MODE });
      } catch (error) {
        planned = { kind: 'skip' as const, reason: error instanceof Error ? error.message : String(error) };
      }

      if (planned.kind === 'abort') {
        // STRICT MODE: controlled failure BEFORE agent execution. Never retried.
        throw new Error(
          `[memory-atlas] required memory context unavailable (${planned.reason}) â€” turn aborted before execution`,
        );
      }
      if (planned.kind === 'skip') {
        log(`context skipped (${compileFailure ?? planned.reason}) ses=${ses}`);
        return;
      }
      output.messages[target.index].parts.unshift(planned.part);
      collector.attachDeliveryNote(ses, planned.note);
      log(
        `delivered memories=${planned.ids.length} fingerprint=sha256:${planned.fingerprint.slice(0, 12)}â€¦ ses=${ses}`,
      );
    },

    'tool.definition': async (input, output) => {
      if (input.toolID !== 'question') return;
      output.description +=
        '\nWhen a PENDING MEMORY ATLAS PROPOSAL is provided, use this native question tool to ask for approval. ' +
        'Show that exact title and summary in one question. Offer exactly "Yes — Attempt to save this entry." ' +
        'and "No — Do not save anything." Keep the custom answer option enabled. A custom answer is revision guidance, never approval.';
    },

    'tool.execute.before': async (input, output) => {
      if (input.tool !== 'question' || !isRecord(output.args)) return;
      const pending = collector.pendingApproval(input.sessionID);
      if (pending === null) return;
      const stored = collector.takeApprovalProposal(input.sessionID, pending.fingerprint);
      if (stored === null) return;
      const questions = (output.args as Record<string, unknown>).questions;
      if (!Array.isArray(questions) || !isRecord(questions[0])) return;
      const question = questions[0];
      if (!isNativeProposalQuestion(output.args, stored) && revisionRequests.get(input.sessionID) === pending.fingerprint) {
        const revision = parseNativeProposalRevision(output.args);
        if (revision !== null) {
          const revisedProposal = {
            ...stored.proposal,
            title: revision.title,
            summary: revision.summary,
            content: revision.content,
            updatedAt: new Date().toISOString(),
          };
          const revisedCandidateId = proposalVersionId(stored.externalRef, input.sessionID, revisedProposal);
          const revised: StoredApprovalProposal = {
            ...stored,
            fingerprint: revisedCandidateId,
            candidateId: revisedCandidateId,
            proposal: revisedProposal,
          };
          const durable = await persistExternalProposal(revised, stored.candidateId);
          if (durable === null || durable.decision !== 'pending') {
            question.question = 'Memory Atlas could not register the revised proposal. Nothing was saved.';
            question.options = [{ label: 'Continue', description: 'Close this notice.' }];
            question.custom = false;
            question.multiple = false;
            return;
          }
          revised.proposalVersion = durable.proposalVersion;
          if (await markExternalProposalPresented(revised) &&
              collector.replaceApprovalProposal(input.sessionID, pending.fingerprint, revised)) {
            question.question = formatNativeProposalQuestion(revision.title, revision.summary);
            question.options = [
              { label: APPROVAL_YES_OPTION, description: 'Save the revised proposal shown above.' },
              { label: APPROVAL_NO_OPTION, description: 'Reject this proposal.' },
            ];
            question.custom = true;
            question.multiple = false;
            revisionRequests.set(input.sessionID, revisedCandidateId);
            collector.markProposalPromptPresented(input.sessionID, revisedCandidateId);
            verifiedQuestionCalls.add(`${input.sessionID}:${input.callID}`);
            return;
          }
        }
      }
      if (!isNativeProposalQuestion(output.args, stored)) return;
      if (stored.externalRef !== undefined && !(await markExternalProposalPresented(stored))) {
        question.question = 'Memory Atlas could not verify the pending proposal. Nothing was saved.';
        question.options = [{ label: 'Continue', description: 'Close this notice.' }];
        question.custom = false;
        question.multiple = false;
        return;
      }
      question.custom = true;
      collector.markProposalPromptPresented(input.sessionID, pending.fingerprint);
      verifiedQuestionCalls.add(`${input.sessionID}:${input.callID}`);
      log(`question.registered candidate=${stored.candidateId.slice(0, 12)} version=${stored.proposalVersion ?? 0} custom=true`);
    },

    'tool.execute.after': async (input, output) => {
      if (input.tool !== 'question') return;
      try {
        const pending = collector.pendingApproval(input.sessionID);
        const stored = pending === null
          ? null
          : collector.takeApprovalProposal(input.sessionID, pending.fingerprint);
        if (pending === null || stored === null || !isNativeProposalQuestion(input.args, stored)) return;
        if (stored.externalRef !== undefined && !verifiedQuestionCalls.delete(`${input.sessionID}:${input.callID}`)) return;

        const selected = nativeQuestionSelection(output.metadata);
        if (selected === null) return;
        if (selected.kind === 'custom') {
          collector.clearProposalPromptPresented(input.sessionID, pending.fingerprint);
          if (/\b(?:don't|do not)\s+save\b|\bnot yet\b/i.test(selected.text)) {
            revisionRequests.delete(input.sessionID);
            output.output += '\n\nMemory Atlas: This custom response is not approval. No decision was submitted and no save was attempted. The proposal will not be prompted again automatically.';
            return;
          }
          revisionRequests.set(input.sessionID, pending.fingerprint);
          output.output += '\n\nMemory Atlas: This custom response is not approval. Revise the complete proposal title, summary, and content. To request approval for that exact new version, call the native question tool with one question whose question field is `MEMORY_ATLAS_REVISED_PROPOSAL` followed by a newline and a JSON object containing only `title`, `summary`, and `content`. The plugin will display the revised title and summary and bind the next Yes to that version. Do not save until the developer selects Yes for the revised proposal.';
          return;
        }

        if (approvalInFlight.has(input.sessionID)) {
          output.output += '\n\nMemory Atlas: An approval decision for this proposal is already processing. Wait for its result.';
          return;
        }
        approvalInFlight.add(input.sessionID);
        showToast(context, 'Checking the selected proposal with Memory Atlas…', 'info');
        const command = `/atlas ${selected.kind === 'yes' ? 'approve' : 'reject'} ${pending.fingerprint}`;
        revisionRequests.delete(input.sessionID);
        const outcome = collector.observeUserPrompt(input.sessionID, [{ type: 'text', text: command }]);
        logCommandOutcome(input.sessionID, outcome);
        if (!outcome.acted || outcome.action !== 'approval-requested') {
          const reason = outcome.acted ? outcome.action : outcome.reason;
          output.output += `\n\nMemory Atlas: The selected proposal could not be processed (${reason}). No save is confirmed.`;
          return;
        }
        showToast(context, 'Submitting your decision and waiting for Memory Atlas…', 'info');
        const notice = await settleConversationalApproval(
          collector,
          input.sessionID,
          outcome.fingerprint,
          outcome.verb,
        );
        output.output += `\n\n${notice}`;
        if (notice.includes('confirmed the database save (HTTP 201)')) {
          settledApprovalSessions.add(input.sessionID);
          showToast(context, 'Memory saved and verified in Memory Atlas.', 'success');
        } else {
          showToast(context, 'Memory Atlas did not return a verified save confirmation.', 'warning');
        }
      } catch (error) {
        output.output += '\n\nMemory Atlas: The decision result could not be verified. No save is confirmed.';
        log(`native approval result unavailable ses=${input.sessionID}: ${error instanceof Error ? error.message : String(error)}`);
      } finally {
        approvalInFlight.delete(input.sessionID);
      }
    },

    event: async ({ event }) => {
      try {
        const { type } = event;
        const props = event.properties ?? {};
        if (type.startsWith('session.')) {
          const ses = props.info?.id ?? props.sessionID ?? '';
          if (!ses) return;
          if (type === 'session.idle') {
            const assistantText = collector.closeExchange(ses) ?? '';
            // PHASE 16 STAGE 2C: surface newly offered task candidates
            // (metadata only). Never interrupts: this runs post-turn.
            logNewOffers(collector, ses);
            const work = executeTransientTaskWork(collector, ses, attemptedUnderstanding);
            transientWork.set(ses, work);
            try {
              await work;
            } finally {
              if (transientWork.get(ses) === work) transientWork.delete(ses);
            }
            // The proposal may only become available once the just-closed
            // completion turn has been analyzed above. Bind its exact approval
            // question after preparation so the user's immediate next-turn
            // yes/no is checked against that proposal instead of being lost.
            const pending = collector.pendingApproval(ses);
            if (pending && /Would you like Memory Atlas to save this summary\? Reply yes or no\./i.test(assistantText)) {
              collector.markProposalPromptPresented(ses, pending.fingerprint);
            }
          } else if (type === 'session.error') {
            const detail =
              typeof props.error === 'string' ? props.error : props.error?.message ?? 'provider error';
            collector.closeExchange(ses, detail.slice(0, 300));
            log(`provider failure recorded honestly ses=${ses}`);
            logNewOffers(collector, ses);
          }
          return;
        }
        if (type === 'message.updated') {
          const info = props.info;
          const ses = info && typeof (info as { sessionID?: string }).sessionID === 'string'
            ? (info as { sessionID?: string }).sessionID!
            : null;
          if (!ses || !info?.id) return;
          collector.observeMessageRole(ses, info.id, info.role);
          return;
        }
        if (type === 'message.part.updated') {
          const part = props.part;
          if (!part || part.type !== 'text') return;
          const ses = collector.sessionOfMessage(part.messageID);
          if (!ses) return;
          if (part.text?.includes('Would you like Memory Atlas to save this summary? Reply yes or no.')) {
            settledApprovalSessions.delete(ses);
          }
          collector.observeTextPart(ses, part);
        }
      } catch (error) {
        log(`event handling skipped: ${error instanceof Error ? error.message : String(error)}`);
      }
    },

    dispose: async () => {
      try {
        for (const ses of collector.knownSessions()) {
          await finalize(collector, ses, attemptedUnderstanding);
        }
        log('disposed; capture outcomes reported above');
      } catch (error) {
        log(`dispose flush issue: ${error instanceof Error ? error.message : String(error)}`);
      }
    },
  };
};

export default MemoryAtlasPlugin;

