import { useMemo } from 'react';
import type {
  SessionClaimView,
  SessionContradictionView,
  SessionDecisionView,
  SessionEpistemicStatusView,
  SessionKnowledgeStructureView,
  SessionProblemView,
  SessionOutcomeView,
  SessionSynthesisCoverageView,
  SessionSynthesisView,
  SessionTopicRelationshipView,
} from './topicApi';
import { MarkdownView } from './markdown';
import styles from './sessionSynthesisPanel.module.css';

interface SessionSynthesisPanelProps {
  synthesis: SessionSynthesisView;
}

export function SessionSynthesisPanel({ synthesis }: SessionSynthesisPanelProps) {
  if (synthesis.status === 'skipped' || synthesis.status === 'unavailable') {
    return (
      <section className={styles.panel} aria-label="Session-level understanding">
        <div className={styles.statusRow}>
          <span className={styles.status}>Session understanding unavailable</span>
          <span className={styles.coverage}>
            {synthesis.coverage.artifactCount}/{synthesis.coverage.topicCount} topic artifacts
          </span>
        </div>
        <p className={styles.muted}>
          {synthesis.reason === 'not-configured'
            ? 'No session synthesis provider is configured for this run.'
            : 'No validated topic artifacts were available for session-level synthesis.'}
        </p>
      </section>
    );
  }
  if (synthesis.status === 'failed' || !synthesis.artifact) {
    return (
      <section className={styles.panel} aria-label="Session-level understanding">
        <div className={styles.statusRow}>
          <span className={`${styles.status} ${styles.failed}`}>Session understanding failed</span>
          <button type="button" className={styles.retryHint} disabled>
            {synthesis.error?.retryable ? 'Retry by understanding again' : 'Retry not available'}
          </button>
        </div>
        <p className={styles.muted}>{synthesis.error?.message ?? 'Session synthesis returned no artifact.'}</p>
      </section>
    );
  }

  const artifact = synthesis.artifact;
  const structure = artifact.structure;
  return (
    <section className={styles.panel} aria-label="Session-level understanding">
      <div className={styles.statusRow}>
        <span className={`${styles.status} ${artifact.status === 'partial' ? styles.partial : styles.available}`}>
          Session understanding {artifact.status === 'partial' ? 'partial' : 'available'}
        </span>
        <span className={styles.coverage}>
          {synthesis.coverage.includedCount}/{synthesis.coverage.topicCount} topics included
        </span>
      </div>
      {artifact.status === 'partial' && <CoverageNote coverage={synthesis.coverage} />}
      <div className={styles.summary}>
        <MarkdownView markdown={artifact.markdown} />
      </div>
      <SessionDetails structure={structure} />
      <Provenance artifact={artifact} />
    </section>
  );
}

/**
 * A partial synthesis must say exactly what it left out. Silently showing a
 * summary over a subset of topics would misrepresent session coverage.
 */
function CoverageNote({ coverage }: { coverage: SessionSynthesisCoverageView }) {
  const parts: string[] = [];
  if (coverage.missingCount > 0) {
    parts.push(`${coverage.missingCount} topic${coverage.missingCount === 1 ? '' : 's'} could not be reconstructed`);
  }
  if (coverage.omittedCount > 0) {
    parts.push(`${coverage.omittedCount} topic${coverage.omittedCount === 1 ? '' : 's'} omitted by the synthesis input budget`);
  }
  if (coverage.reason !== undefined) parts.push(`reason: ${coverage.reason.replace(/_/g, ' ')}`);
  return (
    <p className={styles.partialNote}>
      {parts.join('; ')}. This synthesis does not claim full coverage of the session.
    </p>
  );
}

function SessionDetails({ structure }: { structure: SessionKnowledgeStructureView }) {
  const topicTitles = useMemo(
    () => new Map(structure.topics.map((topic) => [topic.topicId, topic.title])),
    [structure.topics],
  );
  const topicAnchors = useMemo(
    () => new Map(structure.topics.map((topic) => [topic.topicId, `#topic-${topic.candidateId}`])),
    [structure.topics],
  );
  return (
    <div className={styles.details}>
      <details>
        <summary>Structured session findings</summary>
        <div className={styles.detailGrid}>
          <section>
            <h4>Session intent</h4>
            <p>
              <span className={`${styles.epistemic} ${styles[structure.sessionIntent.epistemicStatus]}`}>
                {structure.sessionIntent.epistemicStatus}
              </span>
              {' '}<strong>{structure.sessionIntent.category}</strong>: {structure.sessionIntent.statement}
            </p>
          </section>
          <RelationshipList relationships={structure.topicRelationships} topicTitles={topicTitles} topicAnchors={topicAnchors} />
          <ClaimList title="Major findings" claims={structure.majorFindings} />
          <ClaimList title="Business rules" claims={structure.businessRules} />
          <DecisionList decisions={structure.decisions} />
          <ProblemList problems={structure.problems} />
          <OutcomeList outcomes={structure.outcomes} />
          <ClaimList title="Dependencies" claims={structure.dependencies} />
          <ClaimList title="Constraints" claims={structure.constraints} />
          <ContradictionList contradictions={structure.contradictions} />
          <ClaimList title="Validation evidence" claims={structure.validationEvidence} />
          <ClaimList title="Reusable knowledge" claims={structure.reusableKnowledge} />
          <ClaimList title="Open questions" claims={structure.openQuestions} />
        </div>
      </details>
    </div>
  );
}

function Epistemic({ status }: { status: SessionEpistemicStatusView }) {
  return <em className={`${styles.epistemic} ${styles[status]}`}>{status}</em>;
}

function RelationshipList({
  relationships,
  topicTitles,
  topicAnchors,
}: {
  relationships: SessionTopicRelationshipView[];
  topicTitles: Map<string, string>;
  topicAnchors: Map<string, string>;
}) {
  return (
    <section>
      <h4>Topic relationships</h4>
      {relationships.length === 0 ? <p className={styles.muted}>No evidence-backed relationship established.</p> : (
        <ul className={styles.list}>
          {relationships.map((relationship) => (
            <li key={relationship.relationshipId}>
              <a href={topicAnchors.get(relationship.fromTopicId)}>
                {topicTitles.get(relationship.fromTopicId) ?? relationship.fromTopicId}
              </a>
              {' → '}
              <a href={topicAnchors.get(relationship.toTopicId)}>
                {topicTitles.get(relationship.toTopicId) ?? relationship.toTopicId}
              </a>
              {' · '}<strong>{relationship.type.replace(/_/g, ' ')}</strong> <Epistemic status={relationship.epistemicStatus} />: {relationship.statement}
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}

function ClaimList({ title, claims }: { title: string; claims: SessionClaimView[] }) {
  return (
    <section>
      <h4>{title}</h4>
      {claims.length === 0 ? <p className={styles.muted}>None established.</p> : (
        <ul className={styles.list}>
          {claims.map((claim) => (
            <li key={claim.claimId}>{claim.statement} <Epistemic status={claim.epistemicStatus} /></li>
          ))}
        </ul>
      )}
    </section>
  );
}

function DecisionList({ decisions }: { decisions: SessionDecisionView[] }) {
  return (
    <section>
      <h4>Decisions</h4>
      {decisions.length === 0 ? <p className={styles.muted}>None established.</p> : (
        <ul className={styles.list}>
          {decisions.map((decision) => (
            <li key={decision.decisionId}>{decision.statement} <Epistemic status={decision.epistemicStatus} /></li>
          ))}
        </ul>
      )}
    </section>
  );
}

function ProblemList({ problems }: { problems: SessionProblemView[] }) {
  return (
    <section>
      <h4>Problems and root causes</h4>
      {problems.length === 0 ? <p className={styles.muted}>None established.</p> : (
        <ul className={styles.list}>
          {problems.map((problem) => (
            <li key={problem.problemId}>
              {problem.statement} <em>({problem.status})</em>
              {problem.rootCause
                ? <> Root cause: {problem.rootCause.statement} <Epistemic status={problem.rootCause.epistemicStatus} /></>
                : ' Root cause: not established.'}
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}

function OutcomeList({ outcomes }: { outcomes: SessionOutcomeView[] }) {
  return (
    <section>
      <h4>Outcomes</h4>
      {outcomes.length === 0 ? <p className={styles.muted}>Outcome not established.</p> : (
        <ul className={styles.list}>
          {outcomes.map((outcome) => (
            <li key={outcome.outcomeId}>
              {outcome.statement} <strong>({outcome.status})</strong> <Epistemic status={outcome.epistemicStatus} />
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}

function ContradictionList({ contradictions }: { contradictions: SessionContradictionView[] }) {
  return (
    <section>
      <h4>Contradictions</h4>
      {contradictions.length === 0 ? <p className={styles.muted}>No cross-topic contradiction established.</p> : (
        <ul className={styles.list}>
          {contradictions.map((contradiction) => (
            <li key={contradiction.contradictionId}>
              <strong>{contradiction.status}</strong>: {contradiction.statements.map((entry) => entry.statement).join(' / ')}
              {contradiction.resolution ? ` Resolution: ${contradiction.resolution}` : ''}
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}

function Provenance({ artifact }: { artifact: NonNullable<SessionSynthesisView['artifact']> }) {
  return (
    <details className={styles.provenance}>
      <summary>Session provenance</summary>
      <dl className={styles.provenanceGrid}>
        <div><dt>Artifact</dt><dd><code>{artifact.artifactId}</code></dd></div>
        <div><dt>Version</dt><dd>{artifact.artifactVersion}</dd></div>
        <div><dt>Generator</dt><dd>{artifact.generator.provider}{artifact.generator.model ? `/${artifact.generator.model}` : ''}</dd></div>
        <div><dt>Topic artifacts</dt><dd>{artifact.provenance.contributingArtifactIds.length}</dd></div>
        <div><dt>Source records</dt><dd>{artifact.provenance.sourceRecordIds.length}</dd></div>
        <div><dt>Document hash</dt><dd><code>{artifact.provenance.documentHash.slice(0, 12)}…</code></dd></div>
      </dl>
    </details>
  );
}
