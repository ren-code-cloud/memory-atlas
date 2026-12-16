/**
 * PHASE 16 STAGE 3H — deterministic advisory proposal composition.
 *
 * A pure module: no network, no database, no filesystem, no LLM calls, no
 * randomness (ids are injected), no clock (timestamps are injected). It
 * composes ONE governed-write-ready memory proposal from a transient
 * understanding topic, mirroring the Archive review composer
 * (`src/features/archive/topicReview.ts: composeTopicProposal`) field for
 * field: same defaults (technical_knowledge / medium / 0.5 fallback /
 * ai_extraction), same content fallback (document, else summary + why-lines),
 * same raw_record primary sources.
 *
 * The duplication is deliberate and documented: the plugin bundle cannot
 * import the frontend review layer, and sharing one implementation across
 * the webapp and the native bundle belongs to a later refactor, if ever.
 * The validation script pins behavioral parity on fixtures (defaults,
 * fallbacks, source mapping) and runs the composed output through the real
 * server-side `parseMemory`/`parseDecision` validators, so drift fails loud.
 *
 * Composing is NOT approving: output is advisory input for the existing
 * human-governed decision endpoint. Refusals (null) are honest — a topic
 * without supporting evidence or without a title/summary composes nothing
 * rather than an invalid proposal.
 */

export interface ApprovalTopicView {
  title: string;
  summary: string;
  document?: string;
  whyDiscussed?: string;
  whyNeeded?: string;
  whyImportant?: string;
  confidence?: number;
  supportingRecordIds: string[];
  firstSupportingRecordAt?: string;
  artifact?: {
    topicId: string;
    artifactId: string;
    sourceRecordIds: string[];
    sourceFingerprint: string;
    documentHash: string;
    artifactVersion: number;
  };
}

export interface ComposedApprovalProposal {
  /** Governance candidate id: the offering task's fingerprint (64 hex). */
  candidateId: string;
  /** Flat Memory-shaped JSON, ready for the decisions endpoint. */
  proposal: Record<string, unknown>;
  /** Topic artifact reference, when the understanding run produced one. */
  artifact?: {
    topicId: string;
    artifactId: string;
    sourceRecordIds: string[];
    sourceFingerprint: string;
    documentHash: string;
    artifactVersion: number;
  };
}

function nonEmpty(value: unknown): value is string {
  return typeof value === 'string' && value.trim().length > 0;
}

function confidenceOrDefault(value: unknown): number {
  if (typeof value !== 'number' || !Number.isFinite(value)) return 0.5;
  if (value < 0) return 0;
  if (value > 1) return 1;
  return value;
}

/**
 * Composes one advisory proposal, or null when the topic cannot support a
 * governed write (no title/summary, or no supporting evidence — the server
 * requires raw_record evidence from the decision session).
 */
export function composeApprovalProposal(
  topic: ApprovalTopicView,
  context: { sessionId: string; projectId: string | null; candidateId: string },
  generateId: () => string,
  nowIso: () => string,
): ComposedApprovalProposal | null {
  if (typeof topic !== 'object' || topic === null) return null;
  if (!nonEmpty(topic.title) || !nonEmpty(topic.summary)) return null;
  if (!Array.isArray(topic.supportingRecordIds)) return null;
  const supporting = [...new Set(topic.supportingRecordIds.filter(
    (entry): entry is string => typeof entry === 'string' && entry.length > 0,
  ))];
  if (supporting.length === 0) return null;
  if (typeof context.sessionId !== 'string' || context.sessionId.length === 0) return null;
  if (typeof context.candidateId !== 'string' || context.candidateId.length === 0) return null;

  const whyLines = [
    typeof topic.whyDiscussed === 'string' && topic.whyDiscussed.length > 0
      ? `Why discussed: ${topic.whyDiscussed}` : undefined,
    typeof topic.whyNeeded === 'string' && topic.whyNeeded.length > 0
      ? `Why needed: ${topic.whyNeeded}` : undefined,
    typeof topic.whyImportant === 'string' && topic.whyImportant.length > 0
      ? `Why important: ${topic.whyImportant}` : undefined,
  ].filter((line): line is string => line !== undefined);

  const stamp = nowIso();
  const proposal: Record<string, unknown> = {    id: generateId(),
    type: 'technical_knowledge',
    scope: context.projectId === null ? 'global' : 'project',
    projectId: context.projectId,
    featureIds: [],
    title: topic.title.trim(),
    content: nonEmpty(topic.document)
      ? topic.document
      : [topic.summary.trim(), ...whyLines].join('\n\n'),
    summary: topic.summary.trim(),
    importance: 'medium',
    confidence: confidenceOrDefault(topic.confidence),
    status: 'active',
    origin: 'ai_extraction',
    tags: [],
    sources: supporting.map((recordId) => ({
      id: generateId(),
      kind: 'raw_record',
      role: 'primary',
      sessionId: context.sessionId,
      recordId,
    })),
    createdAt: stamp,
    updatedAt: stamp,
    ...(typeof topic.firstSupportingRecordAt === 'string' && topic.firstSupportingRecordAt.length > 0
      ? { knowledgeEffectiveAt: topic.firstSupportingRecordAt }
      : {}),
  };

  // The governed endpoint requires artifact sources to EXACTLY match the
  // proposal's evidence ids. A mismatched artifact would fail the write with
  // 400 every time, so it is omitted here (the artifact is optional); the
  // valid proposal still stands and the Archive path is unaffected.
  const artifact = topic.artifact !== undefined && sameIdSet(topic.artifact.sourceRecordIds, supporting)
    ? {
      topicId: topic.artifact.topicId,
      artifactId: topic.artifact.artifactId,
      sourceRecordIds: [...topic.artifact.sourceRecordIds],
      sourceFingerprint: topic.artifact.sourceFingerprint,
      documentHash: topic.artifact.documentHash,
      artifactVersion: topic.artifact.artifactVersion,
    }
    : undefined;

  return {
    candidateId: context.candidateId,
    proposal,
    ...(artifact === undefined ? {} : { artifact }),
  };
}

function sameIdSet(left: unknown, right: string[]): boolean {
  if (!Array.isArray(left)) return false;
  if (left.length !== right.length) return false;
  const remaining = new Set(right);
  for (const entry of left) {
    if (typeof entry !== 'string' || !remaining.has(entry)) return false;
    remaining.delete(entry);
  }
  return remaining.size === 0;
}
