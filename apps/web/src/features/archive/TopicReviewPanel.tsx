import { useCallback, useEffect, useMemo, useState } from 'react';
import { useQueryClient } from '@tanstack/react-query';
import {
  archiveKeys,
  recordDecision,
  recordRelationship,
  DOMAIN_MEMORY_TYPES,
  IMPORTANCE_LEVELS,
  type MemoryProposal,
  type RawRecordView,
} from './api';
import {
  understandSessionApi,
  understandSessionRangeApi,
  UNDERSTANDING_FAILURE_COPY,
  UNDERSTANDING_FAILURE_FALLBACK,
  type UnderstandSessionResult,
} from './topicApi';
import {
  composeRelationshipNote,
  composeTopicProposal,
  recordableRelationshipType,
  relationshipChangesLifecycle,
  SUPERSEDENCE_WARNING,
  type TopicReviewDraft,
} from './topicReview';
import { SessionSynthesisPanel } from './SessionSynthesisPanel';
import { TopicKnowledgePanel } from './TopicKnowledgePanel';
import styles from './topicReviewPanel.module.css';

interface SessionUnderstandingProps {
  sessionId: string;
  projectId: string | null;
  /** Starts analysis immediately for the anytime feed flow. */
  autoRun?: boolean;
  /** Transcript records used to resolve evidence references. */
  records: RawRecordView[];
}

type Phase = 'idle' | 'loading' | 'done';
type OutcomeState = 'approved' | 'rejected' | 'deferred' | 'error';

interface TopicOutcome {
  state: OutcomeState;
  message?: string;
  /** Canonical Memory id — present once approval succeeded. */
  memoryId?: string;
}

/** Per-topic, per-suggested-relationship review state (transient; never canonical). */
type RelationshipReviewState =
  | { state: 'recorded'; message?: string }
  | { state: 'dismissed' }
  | { state: 'error'; message: string };

interface TopicRelationshipReviews {
  [relatedMemoryId: string]: RelationshipReviewState;
}

function formatTimestamp(iso: string): string {
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) return iso;
  return date.toLocaleString(undefined, {
    month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit',
  });
}

/** Renders transient understanding candidates and governed human decisions. */
export function SessionUnderstanding({ sessionId, projectId, records, autoRun = false }: SessionUnderstandingProps) {
  const queryClient = useQueryClient();
  const [phase, setPhase] = useState<Phase>('idle');
  const [result, setResult] = useState<UnderstandSessionResult | null>(null);
  const [requestError, setRequestError] = useState<string | null>(null);
  /** Human edits overlay the deterministic base composition. */
  const [edits, setEdits] = useState<Record<string, Partial<MemoryProposal>>>({});
  const [outcomes, setOutcomes] = useState<Record<string, TopicOutcome>>({});
  const [relationshipOutcomes, setRelationshipOutcomes] = useState<Record<string, TopicRelationshipReviews>>({});
  const [pendingId, setPendingId] = useState<string | null>(null);
  /** Task-range understanding bounds (raw text; validated on submit). */
  const [rangeFirst, setRangeFirst] = useState('');
  const [rangeLast, setRangeLast] = useState('');
  const [rangeError, setRangeError] = useState<string | null>(null);

  const runUnderstanding = useCallback(async (): Promise<void> => {
    if (phase === 'loading') return;
    setPhase('loading');
    setRequestError(null);
    try {
      const outcome = await understandSessionApi(sessionId);
      setResult(outcome);
      setPhase('done');
    } catch (error) {
      setRequestError(error instanceof Error ? error.message : String(error));
      setResult(null);
      setPhase('done');
    }
  }, [phase, sessionId]);

  useEffect(() => {
    if (autoRun && phase === 'idle') void runUnderstanding();
  }, [autoRun, phase, runUnderstanding]);

  /**
   * Task-range understanding for one finalized record slice. Same transient
   * review contract as whole-session understanding; the server rejects
   * unresolvable ranges explicitly and never widens to the whole session.
   * Bounds are record sequence numbers (the API contract), not array
   * positions: the highest valid exclusive end is maxSequence + 1.
   */
  const runTaskRangeUnderstanding = useCallback(async (): Promise<void> => {
    if (phase === 'loading') return;
    const valid = /^\d+$/;
    if (!valid.test(rangeFirst.trim()) || !valid.test(rangeLast.trim())) {
      setRangeError('Task range bounds must be non-negative integers.');
      return;
    }
    const first = Number(rangeFirst.trim());
    const last = Number(rangeLast.trim());
    const maxSequence = records.reduce((top, record) => Math.max(top, record.sequence), -1);
    if (first >= last || last > maxSequence + 1) {
      setRangeError(
        `Task range must satisfy 0 <= first < last <= ${maxSequence + 1} (record sequences in this session).`,
      );
      return;
    }
    setRangeError(null);
    setPhase('loading');
    setRequestError(null);
    try {
      const outcome = await understandSessionRangeApi(sessionId, first, last);
      setResult(outcome);
      setPhase('done');
    } catch (error) {
      setRequestError(error instanceof Error ? error.message : String(error));
      setResult(null);
      setPhase('done');
    }
  }, [phase, rangeFirst, rangeLast, records, sessionId]);

  const validTopics = useMemo(
    () => (result?.topics ?? []).filter((topic) => topic.status === 'valid'),
    [result],
  );
  const rejectedTopics = useMemo(
    () => (result?.topics ?? []).filter((topic) => topic.status === 'rejected'),
    [result],
  );

  /** Compose stable proposals for the current result. */
  const baseDrafts = useMemo(() => {
    const map: Record<string, TopicReviewDraft> = {};
    for (const topic of result?.topics ?? []) {
      map[topic.id] = composeTopicProposal(
        topic,
        { sessionId, projectId },
        () => crypto.randomUUID(),
      );
    }
    return map;
  }, [result, projectId, sessionId]);

  const draftFor = useCallback(
    (candidateId: string): TopicReviewDraft | null => {
      const base = baseDrafts[candidateId];
      if (!base) return null;
      return { ...base, proposal: { ...base.proposal, ...(edits[candidateId] ?? {}) } };
    },
    [baseDrafts, edits],
  );

  const updateProposal = useCallback(
    (candidateId: string, patch: Partial<MemoryProposal>): void => {
      setEdits((current) => ({ ...current, [candidateId]: { ...(current[candidateId] ?? {}), ...patch } }));
    },
    [],
  );

  const onApprove = useCallback(
    async (candidateId: string): Promise<void> => {
      if (pendingId) return;
      const base = baseDrafts[candidateId];
      if (!base) return;
      const proposal = { ...base.proposal, ...(edits[candidateId] ?? {}) };
      const artifact = result?.topics?.find((topic) => topic.id === candidateId)?.artifact;
      setPendingId(candidateId);
      try {
        // Keep approval on the governed decision endpoint.
        const decisionResult = await recordDecision(sessionId, {
          candidateId,
          decision: 'approved',
          proposal,
          ...(artifact
            ? {
              artifact: {
                topicId: artifact.topicId,
                artifactId: artifact.artifactId,
                sourceRecordIds: artifact.sourceRecordIds,
                sourceFingerprint: artifact.sourceFingerprint,
                documentHash: artifact.documentHash,
                artifactVersion: artifact.artifactVersion,
              },
            }
            : {}),
        });
        void queryClient.invalidateQueries({ queryKey: archiveKeys.all });
        void queryClient.invalidateQueries({ queryKey: ['memories'] });
        setOutcomes((current) => ({
          ...current,
          [candidateId]: {
            state: 'approved',
            ...(decisionResult.decision.memoryId !== undefined
              ? { memoryId: decisionResult.decision.memoryId }
              : {}),
          },
        }));
      } catch (error) {
        const message = error instanceof Error ? error.message : String(error);
        // Preserve retry safety for an existing canonical id.
        if (/API 400 .*already exists/i.test(message)) {
          void queryClient.invalidateQueries({ queryKey: archiveKeys.all });
          void queryClient.invalidateQueries({ queryKey: ['memories'] });
          setOutcomes((current) => ({
            ...current,
            [candidateId]: { state: 'approved', message: 'Already stored earlier - no duplicate created.' },
          }));
        } else {
          setOutcomes((current) => ({ ...current, [candidateId]: { state: 'error', message } }));
        }
      } finally {
        setPendingId(null);
      }
    },
    [baseDrafts, edits, pendingId, queryClient, result, sessionId],
  );

  /**
   * Records ONE advisory relationship suggestion as a canonical edge. Requires
   * an approved topic (both endpoints must be canonical Memories) and always
   * posts origin='human' — the AI recommendation itself has no write authority.
   */
  const onRecordRelationship = useCallback(
    async (candidateId: string, relatedMemoryId: string): Promise<void> => {
      if (pendingId) return;
      const topic = result?.topics?.find((entry) => entry.id === candidateId);
      const evaluation = topic?.relationship?.relationships.find(
        (entry) => entry.relatedMemoryId === relatedMemoryId,
      );
      const memoryId = outcomes[candidateId]?.memoryId;
      const recordable = evaluation === undefined ? null : recordableRelationshipType(evaluation.relationship);
      if (topic === undefined || evaluation === undefined || memoryId === undefined || recordable === null) return;
      // Lifecycle-changing supersedence gets an explicit human confirmation;
      // no suggestion produces it today, so this is a defensive guard for any
      // future suggestion path.
      if (relationshipChangesLifecycle(recordable) && !window.confirm(SUPERSEDENCE_WARNING)) return;
      setPendingId(candidateId);
      try {
        await recordRelationship({
          sourceMemoryId: memoryId,
          targetMemoryId: relatedMemoryId,
          type: recordable,
          ...(evaluation.why !== undefined ? { why: evaluation.why } : {}),
          ...(evaluation.evidence.length > 0 ? { evidence: evaluation.evidence } : {}),
          ...(evaluation.confidence !== undefined ? { confidence: evaluation.confidence } : {}),
          note: composeRelationshipNote({
            relationship: evaluation.relationship,
            ...(evaluation.why !== undefined ? { why: evaluation.why } : {}),
            ...(evaluation.evidence.length > 0 ? { evidence: evaluation.evidence } : {}),
          }),
        });
        void queryClient.invalidateQueries({ queryKey: ['memories'] });
        setRelationshipOutcomes((current) => ({
          ...current,
          [candidateId]: { ...(current[candidateId] ?? {}), [relatedMemoryId]: { state: 'recorded' } },
        }));
      } catch (error) {
        const message = error instanceof Error ? error.message : String(error);
        // The server's UNIQUE(source, target, type) makes re-recording a
        // duplicate — reported honestly, never fabricated as a second edge.
        if (/API 409 /.test(message)) {
          setRelationshipOutcomes((current) => ({
            ...current,
            [candidateId]: {
              ...(current[candidateId] ?? {}),
              [relatedMemoryId]: { state: 'recorded', message: 'already recorded earlier - no duplicate created' },
            },
          }));
        } else {
          setRelationshipOutcomes((current) => ({
            ...current,
            [candidateId]: {
              ...(current[candidateId] ?? {}),
              [relatedMemoryId]: { state: 'error', message },
            },
          }));
        }
      } finally {
        setPendingId(null);
      }
    },
    [outcomes, pendingId, result],
  );

  /** Dismissal is a transient human decision — nothing canonical is written. */
  const onDismissRelationship = useCallback(
    (candidateId: string, relatedMemoryId: string): void => {
      setRelationshipOutcomes((current) => ({
        ...current,
        [candidateId]: {
          ...(current[candidateId] ?? {}),
          [relatedMemoryId]: { state: 'dismissed' },
        },
      }));
    },
    [],
  );

  const onDecision = useCallback(
    async (candidateId: string, decision: 'rejected' | 'deferred'): Promise<void> => {
      if (pendingId) return;
      setPendingId(candidateId);
      try {
        await recordDecision(sessionId, { candidateId, decision });
        setOutcomes((current) => ({
          ...current,
          [candidateId]: {
            state: decision,
            ...(decision === 'deferred' ? { message: 'deferred — review again anytime' } : {}),
          },
        }));
      } catch (error) {
        const message = error instanceof Error ? error.message : String(error);
        setOutcomes((current) => ({ ...current, [candidateId]: { state: 'error', message } }));
      } finally {
        setPendingId(null);
      }
    },
    [pendingId, sessionId],
  );

  return (
      <section className={styles.section} aria-label={autoRun ? 'Memory suggestion review' : 'Session understanding'}>
      {!autoRun && <div className={styles.actionBar}>
        <button
          type="button"
          className={styles.understandButton}
          disabled={phase === 'loading'}
          onClick={() => void runUnderstanding()}
        >
          {phase === 'loading' ? 'Understanding session...' : 'Understand Session'}
        </button>
        <span className={styles.hint}>
          Analyzes this captured conversation and proposes structured topics for your review.
          Nothing is stored until you approve.
        </span>
      </div>}
      {!autoRun && <div className={styles.actionBar}>
        <label className={styles.field}>
          <span>Task range start (inclusive)</span>
          <input
            aria-label="Task range start (inclusive)"
            inputMode="numeric"
            value={rangeFirst}
            disabled={phase === 'loading'}
            onChange={(event) => setRangeFirst(event.target.value)}
          />
        </label>
        <label className={styles.field}>
          <span>Task range end (exclusive)</span>
          <input
            aria-label="Task range end (exclusive)"
            inputMode="numeric"
            value={rangeLast}
            disabled={phase === 'loading'}
            onChange={(event) => setRangeLast(event.target.value)}
          />
        </label>
        <button
          type="button"
          className={styles.understandButton}
          disabled={phase === 'loading'}
          onClick={() => void runTaskRangeUnderstanding()}
        >
          {phase === 'loading' ? 'Understanding task range...' : 'Understand task range'}
        </button>
        <span className={styles.hint}>
          Analyzes only records [first, last) of this session ({records.length} records).
          Unresolvable ranges fail explicitly instead of widening.
        </span>
      </div>}
      {rangeError !== null && (
        <p className={styles.errorBadge} role="alert">{rangeError}</p>
      )}
      {result?.range !== undefined && (
        <p className={styles.hint}>
          Task range [{result.range.seqFirst}, {result.range.seqLastExclusive}) of{' '}
          {result.range.sessionRecordCount} records.
        </p>
      )}

      <div aria-live="polite">
        {phase === 'loading' && (
          <p className={styles.loading}>
            Understanding session... Analyzing the captured conversation and identifying distinct
            topics. This can take up to a couple of minutes.
          </p>
        )}

        {phase === 'done' && requestError !== null && (
          <div className={styles.failure} role="alert">
            <p className={styles.failureTitle}>Understanding request failed.</p>
            <p className={styles.failureDetail}>{requestError}</p>
          </div>
        )}

        {phase === 'done' && result?.status === 'empty' && (
          <div className={styles.emptyResult}>
            <p className={styles.emptyTitle}>Analysis completed - no topics found.</p>
            <p className={styles.emptyHint}>
              This session does not contain semantic conversation records suitable for
              understanding.
            </p>
          </div>
        )}

        {phase === 'done' && result?.status === 'failed' && result.error && (() => {
          const failureCopy = UNDERSTANDING_FAILURE_COPY[result.error?.kind as keyof typeof UNDERSTANDING_FAILURE_COPY] ?? UNDERSTANDING_FAILURE_FALLBACK;
          return (
          <div className={styles.failure} role="alert">
            <p className={styles.failureTitle}>{failureCopy.title}</p>
            <p className={styles.failureDetail}>{result.error?.message}</p>
            {failureCopy.retryHint && (
              <button type="button" className={styles.retryButton} onClick={() => void runUnderstanding()}>
                Try Again
              </button>
            )}
          </div>
          );
        })()}
      </div>

      {result?.status === 'success' && result.sessionSynthesis && (
        <SessionSynthesisPanel synthesis={result.sessionSynthesis} />
      )}

      {result?.status === 'success' && result.topics.length === 0 && (
        <div className={styles.emptyResult}>
          <p className={styles.emptyTitle}>No memory suggestion this time.</p>
          <p className={styles.emptyHint}>Nothing was saved. You can feed Atlas another item whenever you like.</p>
        </div>
      )}

      {result?.status === 'success' && result.topics.length > 0 && (
        <div className={styles.reviewArea}>
          <p className={styles.metaLine}>
            {validTopics.length} proposed topic{validTopics.length === 1 ? '' : 's'} - review each
            before adding it to Memory Atlas. Evidence is read-only.
          </p>
          {result.meta && (
            <p className={styles.metaLine}>
              Understanding provider: {result.meta.provider}{result.meta.model ? `/${result.meta.model}` : ''} · {result.meta.promptVersion}
            </p>
          )}
          {(result.qualification === 'unavailable' || result.relationship === 'unavailable') && (
            <p className={styles.metaLine}>Advisory analysis was unavailable; topic reconstruction remains reviewable.</p>
          )}

          {rejectedTopics.map((topic) => (
            <div key={topic.id} className={`${styles.card} ${styles.rejectedCard}`}>
              <span className={styles.badge}>rejected by validation</span>
              <ul className={styles.rejectionList}>
                {topic.rejections.map((rejection, index) => (
                  <li key={index}>
                    [{rejection.stage}] {rejection.rule}: {rejection.detail}
                  </li>
                ))}
              </ul>
            </div>
          ))}

          {validTopics.map((topic, index) => {
            const draft = draftFor(topic.id);
            if (!draft) return null;
            const outcome = outcomes[topic.id];
            const busy = pendingId === topic.id;
            const first = records.find((record) => record.id === topic.supportingRecordIds[0]);
            const last = records.find(
              (record) =>
                record.id === topic.supportingRecordIds[topic.supportingRecordIds.length - 1],
            );
            return (
              <article id={`topic-${topic.id}`} key={topic.id} className={styles.card} aria-label={`Topic ${index + 1}`}>
                <header className={styles.cardHead}>
                  <span className={styles.topicNo}>Topic {String(index + 1).padStart(2, '0')}</span>
                  {outcome?.state === 'approved' && (
                    <span className={styles.approvedBadge}>
                      approved as durable memory{outcome.message ? ` (${outcome.message})` : ''}
                    </span>
                  )}
                  {outcome?.state === 'rejected' && (
                    <span className={styles.rejectedBadge}>
                      discarded - you can re-run Understand Session anytime
                    </span>
                  )}
                  {outcome?.state === 'deferred' && (
                    <span className={styles.originNote}>
                      {outcome.message ?? 'deferred — review again anytime'}
                    </span>
                  )}
                  {outcome?.state === 'error' && (
                    <span className={styles.errorBadge} role="alert">{outcome.message}</span>
                  )}
                </header>

                {outcome?.state === 'approved' || outcome?.state === 'rejected' ? (
                  <>
                    <p className={styles.settled}>
                      {outcome.state === 'approved'
                        ? 'This knowledge is now an active Memory, with provenance back to this session.'
                        : 'Nothing was stored. The captured session remains archived.'}
                    </p>
                    {outcome.state === 'approved' && topic.relationship !== undefined && (
                      <div className={styles.block}>
                        <h5 className={styles.blockLabel}>
                          Suggested relationships (AI — your decision)
                        </h5>
                        {topic.relationship.relationships.map((entry) => {
                          const review = relationshipOutcomes[topic.id]?.[entry.relatedMemoryId];
                          const recordable = recordableRelationshipType(entry.relationship);
                          return (
                            <div key={entry.relatedMemoryId} className={styles.relationshipRow}>
                              <p className={styles.qualificationWhy}>
                                <code className={styles.reuseMemoryId}>{entry.relatedMemoryId.slice(0, 13)}…</code>{' '}
                                <strong>{entry.relationship}</strong>
                                {entry.confidence !== undefined
                                  ? ` (confidence ${entry.confidence.toFixed(2)})`
                                  : ''}
                              </p>
                              {entry.why && <p className={styles.qualificationWhy}>{entry.why}</p>}
                              {entry.evidence.length > 0 && (
                                <p className={styles.qualificationWhy}>
                                  Evidence: {entry.evidence.join(' · ')}
                                </p>
                              )}
                              {review === undefined && recordable !== null && (
                                <div className={styles.actionButtons}>
                                  <button
                                    type="button"
                                    className={styles.approveButton}
                                    disabled={pendingId === topic.id}
                                    onClick={() =>
                                      void onRecordRelationship(topic.id, entry.relatedMemoryId)
                                    }
                                  >
                                    Record {recordable.replace(/_/g, ' ')}
                                  </button>
                                  <button
                                    type="button"
                                    className={styles.rejectButton}
                                    disabled={pendingId === topic.id}
                                    onClick={() => onDismissRelationship(topic.id, entry.relatedMemoryId)}
                                  >
                                    Dismiss
                                  </button>
                                </div>
                              )}
                              {review === undefined && recordable === null && (
                                <p className={styles.whyText}>
                                  {entry.relationship === 'duplicate'
                                    ? 'Suggested duplicate — governed by dedup, not by a relationship edge. Nothing recorded.'
                                    : 'No canonical relationship represents this suggestion. Nothing recorded.'}
                                </p>
                              )}
                              {review?.state === 'recorded' && (
                                <p className={styles.approvedBadge}>
                                  recorded as {recordable?.replace(/_/g, ' ')} (origin: human)
                                  {review.message ? ` — ${review.message}` : ''}
                                </p>
                              )}
                              {review?.state === 'dismissed' && (
                                <p className={styles.originNote}>
                                  dismissed — no canonical relationship was created
                                </p>
                              )}
                              {review?.state === 'error' && (
                                <p className={styles.errorBadge} role="alert">{review.message}</p>
                              )}
                            </div>
                          );
                        })}
                      </div>
                    )}
                  </>
                ) : (
                  <>
                    <label className={styles.titleField}>
                      <span>Topic title</span>
                      <input
                        className={styles.topicTitle}
                        value={draft.proposal.title}
                        onChange={(event) => updateProposal(topic.id, { title: event.target.value })}
                        disabled={busy}
                        aria-label={`Title for topic ${index + 1}`}
                      />
                    </label>
                    <p className={styles.confidence}>
                      Model confidence: {(draft.proposal.confidence ?? 0).toFixed(2)}
                      <span className={styles.confidenceNote}>
                        {' '}
                        (self-assessed, not calibrated correctness)
                      </span>
                    </p>

                    {topic.qualification && (
                      <div
                        className={`${styles.qualification} ${
                          topic.qualification.decision === 'new_memory_candidate'
                            ? styles.qualificationPositive
                            : topic.qualification.decision === 'possible_existing_knowledge'
                              ? styles.qualificationReview
                              : styles.qualificationNegative
                        }`}
                      >
                        <h5 className={styles.qualificationLabel}>
                          Qualification: {topic.qualification.decision.replace(/_/g, ' ')}
                          <span className={styles.qualificationNote}>
                            {' '}
                            (AI recommendation — you decide)
                          </span>
                        </h5>
                        {topic.qualification.why && (
                          <p className={styles.qualificationWhy}>{topic.qualification.why}</p>
                        )}
                        {topic.qualification.reusableKnowledge.length > 0 && (
                          <p className={styles.qualificationWhy}>
                            Reusable: {topic.qualification.reusableKnowledge.join(' · ')}
                          </p>
                        )}
                        {topic.qualification.relatedMemoryIds.length > 0 && (
                          <p className={styles.qualificationWhy}>
                            Related existing memories: {topic.qualification.relatedMemoryIds.length}
                          </p>
                        )}
                      </div>
                    )}

                    {topic.relationship && (
                      <div
                        className={`${styles.qualification} ${
                          topic.relationship.relationships.some((r) => r.relationship === 'contradicts')
                            ? styles.qualificationContradiction
                            : topic.relationship.relationships.some((r) => r.relationship === 'extends' || r.relationship === 'duplicate')
                              ? styles.qualificationReview
                              : styles.qualificationNegative
                        }`}
                      >
                        <h5 className={styles.qualificationLabel}>
                          Relationship:{' '}
                          {topic.relationship.relationships.length === 0
                            ? 'new (no analyzed overlap)'
                            : topic.relationship.relationships.map((entry) => entry.relationship).join(', ')}
                          <span className={styles.qualificationNote}>
                            {' '}
                            (AI recommendation — you decide)
                          </span>
                        </h5>
                        {topic.relationship.relationships.some((entry) => entry.relationship === 'contradicts') && (
                          <p className={styles.qualificationWhy}>
                            <strong>CONTRADICTS EXISTING KNOWLEDGE — review carefully.</strong> The system
                            does not claim either side is wrong; you decide.
                          </p>
                        )}
                        {topic.relationship.relationships.map((entry) => (
                          <p key={entry.relatedMemoryId} className={styles.qualificationWhy}>
                            {entry.relationship === 'contradicts' ? '⚠ ' : ''}
                            <code className={styles.reuseMemoryId}>{entry.relatedMemoryId.slice(0, 13)}…</code>{' '}
                            {entry.relationship}: {entry.why ?? ''}
                            {entry.evidence.length > 0 ? ` — ${entry.evidence.join(' · ')}` : ''}
                          </p>
                        ))}
                        {topic.relationship.relationships.length === 0 && topic.relationship.why && (
                          <p className={styles.qualificationWhy}>{topic.relationship.why}</p>
                        )}
                      </div>
                    )}

                    {topic.artifact ? (
                      <TopicKnowledgePanel
                        artifact={topic.artifact}
                        markdown={draft.proposal.content}
                        disabled={busy}
                        onMarkdownChange={(content) => updateProposal(topic.id, { content })}
                      />
                    ) : (
                      <p className={styles.whyText}>
                        No validated topic knowledge artifact was produced for this candidate.
                      </p>
                    )}

                    <div className={styles.block}>
                      <h5 className={styles.blockLabel}>Summary</h5>
                      <textarea
                        rows={2}
                        value={draft.proposal.summary}
                        onChange={(event) =>
                          updateProposal(topic.id, { summary: event.target.value })
                        }
                        disabled={busy}
                        aria-label={`Summary for topic ${index + 1}`}
                      />
                    </div>

                    {draft.whyDiscussed && (
                      <div className={styles.block}>
                        <h5 className={styles.blockLabel}>Why was this topic discussed?</h5>
                        <p className={styles.whyText}>{draft.whyDiscussed}</p>
                      </div>
                    )}
                    {draft.whyNeeded && (
                      <div className={styles.block}>
                        <h5 className={styles.blockLabel}>Why was it needed?</h5>
                        <p className={styles.whyText}>{draft.whyNeeded}</p>
                      </div>
                    )}
                    {draft.whyImportant && (
                      <div className={styles.block}>
                        <h5 className={styles.blockLabel}>Why is it important?</h5>
                        <p className={styles.whyText}>{draft.whyImportant}</p>
                      </div>
                    )}

                    <div className={styles.grid}>
                      <label className={styles.field}>
                        <span>Type</span>
                        <select
                          value={draft.proposal.type}
                          onChange={(event) => updateProposal(topic.id, { type: event.target.value })}
                          disabled={busy}
                        >
                          {DOMAIN_MEMORY_TYPES.map((type) => (
                            <option key={type} value={type}>{type}</option>
                          ))}
                        </select>
                      </label>
                      <label className={styles.field}>
                        <span>Importance</span>
                        <select
                          value={draft.proposal.importance}
                          onChange={(event) =>
                            updateProposal(topic.id, { importance: event.target.value })
                          }
                          disabled={busy}
                        >
                          {IMPORTANCE_LEVELS.map((level) => (
                            <option key={level} value={level}>{level}</option>
                          ))}
                        </select>
                      </label>
                      <label className={styles.field}>
                        <span>Tags (comma separated)</span>
                        <input
                          value={draft.proposal.tags.join(', ')}
                          onChange={(event) =>
                            updateProposal(topic.id, {
                              tags: event.target.value.split(',').map((tag) => tag.trim()).filter(Boolean),
                            })
                          }
                          disabled={busy}
                        />
                      </label>
                    </div>

                    <fieldset className={styles.evidence}>
                      <legend>Evidence</legend>
                      <p className={styles.evidenceRange}>
                        Supporting conversation: Messages {topic.sourceSequenceRange.first}
                        {'-'}
                        {topic.sourceSequenceRange.last}
                        {first && last && (
                          <>
                            {' '}| {formatTimestamp(first.occurredAt)} -{' '}
                            {formatTimestamp(last.occurredAt)}
                          </>
                        )}
                      </p>
                      <details>
                        <summary>
                          View supporting conversation ({topic.supportingRecordIds.length})
                        </summary>
                        <ul className={styles.evidenceList}>
                          {topic.supportingRecordIds.map((recordId) => {
                            const record = records.find((entry) => entry.id === recordId);
                            return (
                              <li key={recordId}>
                                {record ? (
                                  <span>
                                    <strong>{record.author}</strong> #{record.sequence}:{' '}
                                    "{record.content.slice(0, 160)}
                                    {record.content.length > 160 ? '...' : ''}"
                                  </span>
                                ) : (
                                  <span className={styles.unresolved}>record {recordId}</span>
                                )}
                              </li>
                            );
                          })}
                        </ul>
                      </details>
                    </fieldset>

                    <div className={styles.actions}>
                      <span className={styles.decisionLabel}>
                        Your decision (AI recommendations above are advisory):
                      </span>
                      <div className={styles.actionButtons}>
                        <button
                          type="button"
                          className={styles.rejectButton}
                          disabled={busy}
                          onClick={() => void onDecision(topic.id, 'rejected')}
                        >
                          Reject
                        </button>
                        <button
                          type="button"
                          className={styles.deferButton}
                          disabled={busy}
                          onClick={() => void onDecision(topic.id, 'deferred')}
                        >
                          Defer
                        </button>
                        <button
                          type="button"
                          className={styles.approveButton}
                          disabled={busy}
                          onClick={() => void onApprove(topic.id)}
                        >
                          {busy ? 'Approving...' : 'Approve as Memory'}
                        </button>
                      </div>
                      <span className={styles.originNote}>
                        origin: ai_extraction · decisions are recorded by you
                      </span>
                    </div>
                  </>
                )}
              </article>
            );
          })}
        </div>
      )}
    </section>
  );
}
