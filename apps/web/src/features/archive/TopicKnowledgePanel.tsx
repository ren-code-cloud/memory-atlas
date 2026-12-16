import type { ReactNode } from 'react';
import type { TopicKnowledgeArtifactView, TopicKnowledgeClaimView } from './topicApi';
import { MarkdownView } from './markdown';
import styles from './topicKnowledgePanel.module.css';

interface TopicKnowledgePanelProps {
  artifact: TopicKnowledgeArtifactView;
  markdown: string;
  disabled: boolean;
  onMarkdownChange: (value: string) => void;
}

export function TopicKnowledgePanel({
  artifact,
  markdown,
  disabled,
  onMarkdownChange,
}: TopicKnowledgePanelProps) {
  const knowledge = artifact.knowledge;
  const sectionCount = [
    knowledge.context,
    knowledge.problem === undefined ? [] : [knowledge.problem],
    knowledge.rootCause === undefined ? [] : [knowledge.rootCause],
    knowledge.requirements,
    knowledge.constraints,
    knowledge.investigation,
    knowledge.findings,
    knowledge.optionsConsidered,
    knowledge.decisions,
    knowledge.implementation,
    knowledge.validation,
    knowledge.outcomes,
    knowledge.lessons,
    knowledge.reusableKnowledge,
    knowledge.unresolved,
  ].reduce((count, claims) => count + claims.length, 1);

  return (
    <details className={styles.panel}>
      <summary>
        Reconstructed knowledge · {sectionCount} sections · {artifact.coverage.evidenceRecordCount} evidence records
      </summary>
      <div className={styles.meta}>
        <span>Type: {knowledge.topicType}</span>
        <span>Status: {artifact.status}</span>
        <span>{artifact.coverage.factCount} facts</span>
        <span>{artifact.coverage.inferenceCount} inferences</span>
        <span>{artifact.coverage.unknownCount} unknown</span>
      </div>

      <div className={styles.structure}>
        <ClaimSection title="Business intent" claims={[knowledge.intent]} />
        <ClaimSection title="Topic context" claims={knowledge.context} />
        <ClaimSection title="Problem" claims={knowledge.problem === undefined ? [] : [knowledge.problem]} />
        <ClaimSection title="Root cause" claims={knowledge.rootCause === undefined ? [] : [knowledge.rootCause]} />
        <ClaimSection title="Requirements" claims={knowledge.requirements} />
        <ClaimSection title="Constraints" claims={knowledge.constraints} />
        <ClaimSection title="Investigation" claims={knowledge.investigation} />
        <ClaimSection title="Findings" claims={knowledge.findings} />
        <OptionSection artifact={artifact} />
        <DecisionSection artifact={artifact} />
        <ClaimSection title="Implementation / changes" claims={knowledge.implementation} />
        <ClaimSection title="Validation" claims={knowledge.validation} />
        <OutcomeSection artifact={artifact} />
        <ClaimSection title="Lessons" claims={knowledge.lessons} />
        <ClaimSection title="Reusable knowledge" claims={knowledge.reusableKnowledge} />
        <ClaimSection title="Unresolved questions" claims={knowledge.unresolved} />
      </div>

      <details className={styles.disclosure}>
        <summary>Human-readable document</summary>
        <div className={styles.document}><MarkdownView markdown={artifact.markdown} /></div>
      </details>
      <details className={styles.disclosure}>
        <summary>Edit document before approval</summary>
        <textarea
          rows={10}
          value={markdown}
          onChange={(event) => onMarkdownChange(event.target.value)}
          disabled={disabled}
          aria-label="Editable topic knowledge document"
        />
      </details>

      <details className={styles.disclosure}>
        <summary>Evidence manifest ({artifact.sources.length})</summary>
        <ul className={styles.sources}>
          {artifact.sources.map((source) => (
            <li key={source.recordId}>
              <strong>#{source.sequence} {source.author}</strong> · {source.occurredAt} · <code>{source.recordId}</code>
            </li>
          ))}
        </ul>
      </details>
      <details className={styles.disclosure}>
        <summary>Artifact provenance</summary>
        <dl className={styles.provenance}>
          <div><dt>Artifact</dt><dd><code>{artifact.artifactId}</code></dd></div>
          <div><dt>Topic</dt><dd><code>{artifact.topicId}</code></dd></div>
          <div><dt>Version</dt><dd>{artifact.artifactVersion}</dd></div>
          <div><dt>Generator</dt><dd>{artifact.generator.provider}{artifact.generator.model ? `/${artifact.generator.model}` : ''}</dd></div>
          <div><dt>Knowledge hash</dt><dd><code>{artifact.knowledgeHash.slice(0, 12)}…</code></dd></div>
          <div><dt>Document hash</dt><dd><code>{artifact.documentHash.slice(0, 12)}…</code></dd></div>
          <div><dt>Source fingerprint</dt><dd><code>{artifact.sourceFingerprint.slice(0, 12)}…</code></dd></div>
        </dl>
      </details>
    </details>
  );
}

function ClaimSection({ title, claims }: { title: string; claims: TopicKnowledgeClaimView[] }) {
  if (claims.length === 0) return null;
  return (
    <section className={styles.section}>
      <h5>{title}</h5>
      <ul>{claims.map((claim) => <Claim key={claim.claimId} claim={claim} />)}</ul>
    </section>
  );
}

function Claim({ claim }: { claim: TopicKnowledgeClaimView }) {
  return (
    <li>
      <span className={`${styles.status} ${styles[claim.epistemicStatus]}`}>{claim.epistemicStatus}</span>
      <span>{claim.statement}</span>
      <Evidence ids={claim.evidenceRecordIds} />
    </li>
  );
}

function OptionSection({ artifact }: { artifact: TopicKnowledgeArtifactView }) {
  const options = artifact.knowledge.optionsConsidered;
  if (options.length === 0) return null;
  return (
    <section className={styles.section}>
      <h5>Options considered</h5>
      <ul>
        {options.map((option) => (
          <li key={option.optionId}>
            <span className={styles.status}>{option.disposition}</span>
            <span>{option.description}</span>
            {option.rationale && <span className={styles.rationale}>Rationale: {option.rationale}</span>}
            <Evidence ids={option.evidenceRecordIds} />
          </li>
        ))}
      </ul>
    </section>
  );
}

function DecisionSection({ artifact }: { artifact: TopicKnowledgeArtifactView }) {
  const decisions = artifact.knowledge.decisions;
  if (decisions.length === 0) return null;
  return (
    <section className={styles.section}>
      <h5>Decisions</h5>
      <ul>
        {decisions.map((decision) => (
          <li key={decision.decisionId}>
            <span className={`${styles.status} ${styles[decision.epistemicStatus]}`}>{decision.epistemicStatus}</span>
            <span>{decision.statement}</span>
            {decision.rationale && <span className={styles.rationale}>Rationale: {decision.rationale}</span>}
            {decision.alternatives?.length ? <span className={styles.rationale}>Alternatives: {decision.alternatives.join(' · ')}</span> : null}
            <Evidence ids={decision.evidenceRecordIds} />
          </li>
        ))}
      </ul>
    </section>
  );
}

function OutcomeSection({ artifact }: { artifact: TopicKnowledgeArtifactView }) {
  const outcomes = artifact.knowledge.outcomes;
  if (outcomes.length === 0) return null;
  return (
    <section className={styles.section}>
      <h5>Outcomes</h5>
      <ul>
        {outcomes.map((outcome) => (
          <li key={outcome.outcomeId}>
            <span className={styles.status}>{outcome.state}</span>
            <span>{outcome.statement}</span>
            <Evidence ids={outcome.evidenceRecordIds} />
          </li>
        ))}
      </ul>
    </section>
  );
}

function Evidence({ ids }: { ids: string[] }): ReactNode {
  return ids.length === 0
    ? <span className={styles.evidence}>no direct evidence</span>
    : <span className={styles.evidence}>evidence: {ids.join(', ')}</span>;
}
