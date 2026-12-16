import type {
  KnowledgeEvolutionEvidenceView,
  KnowledgeEvolutionEventView,
  KnowledgeEvolutionResultView,
} from './evolutionApi';
import { MarkdownView } from './markdown';
import styles from './knowledgeEvolutionPanel.module.css';

interface KnowledgeEvolutionPanelProps {
  evolution: KnowledgeEvolutionResultView;
  /** Markdown is application-rendered on the server; never provider-authored. */
  markdown?: string;
}

const EVENT_LABEL: Record<string, string> = {
  introduced: 'Introduced',
  reused: 'Reused',
  extended: 'Extended',
  adapted: 'Adapted',
  validated: 'Validated',
  contradicted: 'Contradicted',
  superseded: 'Superseded',
  deprecated: 'Deprecated',
};

const SIGNAL_MEANING: Record<string, string> = {
  retrieved: 'Retrieved only — retrieval is not evidence of use.',
  delivered: 'Delivered as reference context — exposure, not proof of reuse.',
  applicable: 'Applicability was evaluated.',
  reused: 'An actor reported actually using the knowledge.',
  validated: 'An actor reported the knowledge worked in practice.',
  governance: 'A human governance decision already exists.',
};

export function KnowledgeEvolutionPanel({ evolution, markdown }: KnowledgeEvolutionPanelProps) {
  if (evolution.status === 'unavailable' || evolution.events.length === 0) {
    return (
      <section className={styles.panel} aria-label="Knowledge evolution">
        <div className={styles.statusRow}>
          <span className={styles.status}>Knowledge evolution {evolution.status}</span>
        </div>
        <p className={styles.muted}>
          {evolution.reason === 'no-origin'
            ? 'The origin of this Memory could not be resolved from its provenance, so its history is unknown.'
            : evolution.reason === 'no-evidence'
              ? 'No later evidence about this Memory is recorded. Nothing is known about what happened after it was created.'
              : 'No cross-session evolution evidence is available for this Memory.'}
        </p>
      </section>
    );
  }

  const conflicts = evolution.events.filter((event) => event.status === 'conflict').length;
  const unknownChronology = evolution.events.filter((event) => event.observedAt === null).length;

  return (
    <section className={styles.panel} aria-label="Knowledge evolution">
      <div className={styles.statusRow}>
        <span className={`${styles.status} ${conflicts > 0 ? styles.partial : styles.available}`}>
          Knowledge evolution {evolution.status}
        </span>
        <span className={styles.coverage}>
          {evolution.events.length} events · {evolution.analysis.laterSessionsExamined} later sessions examined
        </span>
      </div>

      {conflicts > 0 && (
        <p className={styles.conflictNote}>
          {conflicts} event{conflicts === 1 ? '' : 's'} record conflicting later evidence. Nothing is
          decided automatically — a human decision is required to change canonical state.
        </p>
      )}

      <Origin origin={evolution.origin} />

      <details className={styles.disclosure} open>
        <summary>Evolution timeline ({evolution.events.length})</summary>
        <ol className={styles.timeline}>
          {evolution.events.map((event) => <EventRow key={event.evolutionId} event={event} />)}
        </ol>
        {unknownChronology > 0 && (
          <p className={styles.muted}>
            {unknownChronology} event{unknownChronology === 1 ? '' : 's'} have no resolvable timestamp and
            are listed last without an invented position.
          </p>
        )}
      </details>

      <details className={styles.disclosure}>
        <summary>Full evolution document</summary>
        <div className={styles.document}>
          {markdown !== undefined
            ? <MarkdownView markdown={markdown} />
            : <p className={styles.muted}>No rendered document available.</p>}
        </div>
      </details>

      {evolution.rejected.length > 0 && (
        <details className={styles.disclosure}>
          <summary>Not established ({evolution.rejected.length})</summary>
          <ul className={styles.rejectedList}>
            {evolution.rejected.map((rejection) => (
              <li key={`${rejection.rule}-${rejection.source ?? 'na'}`}>
                <strong>{rejection.rule}</strong> — {rejection.detail}
              </li>
            ))}
          </ul>
        </details>
      )}

      <p className={styles.governance}>
        Advisory only. This view does not create, approve, reject, merge, delete, supersede,
        archive, or resolve any canonical Memory.
      </p>
    </section>
  );
}

function Origin({ origin }: { origin: KnowledgeEvolutionResultView['origin'] }) {
  return (
    <div className={styles.origin}>
      <h5>Origin</h5>
      {origin.resolution === 'resolved' && origin.sessionId !== null ? (
        <p>
          Originating session <code>{origin.sessionId.slice(0, 13)}…</code>
          {origin.occurredAt !== null && <> · {origin.occurredAt}</>}
          {` · ${origin.sourceRecordIds.length} record(s)`}
        </p>
      ) : (
        <p>
          <span className={`${styles.badge} ${styles.unknown}`}>unknown</span>
          {' '}{origin.detail}
        </p>
      )}
    </div>
  );
}

function EventRow({ event }: { event: KnowledgeEvolutionEventView }) {
  return (
    <li className={styles.event}>
      <div className={styles.eventHead}>
        <strong className={styles.eventType}>{EVENT_LABEL[event.eventType] ?? event.eventType}</strong>
        <span className={`${styles.badge} ${styles[event.status]}`}>{event.status}</span>
        <span className={styles.signal} title={SIGNAL_MEANING[event.signal]}>
          signal: {event.signal}
        </span>
        <time className={styles.when} dateTime={event.observedAt ?? undefined}>
          {event.observedAt ?? 'time unknown'}
        </time>
      </div>
      <p className={styles.explanation}>{event.explanation}</p>
      <dl className={styles.refs}>
        <div>
          <dt>Origin session</dt>
          <dd>{event.originSessionId ?? 'unknown'}</dd>
        </div>
        <div>
          <dt>Later session</dt>
          <dd>{event.targetSessionId || 'n/a'}</dd>
        </div>
        {event.targetMemoryId !== null && (
          <div><dt>Later memory</dt><dd>{event.targetMemoryId}</dd></div>
        )}
        {event.confidence !== undefined && (
          <div><dt>Confidence</dt><dd>{event.confidence.toFixed(2)}</dd></div>
        )}
      </dl>
      {event.evidence.length > 0 && (
        <details className={styles.evidence}>
          <summary>Evidence ({event.evidence.length})</summary>
          <ul>
            {event.evidence.map((entry, index) => <EvidenceRow key={`${entry.kind}-${index}`} evidence={entry} />)}
          </ul>
        </details>
      )}
    </li>
  );
}

function EvidenceRow({ evidence }: { evidence: KnowledgeEvolutionEvidenceView }) {
  return (
    <li>
      <strong>{evidence.kind}</strong>
      {evidence.actor !== undefined && ` · actor ${evidence.actor}`}
      {evidence.sessionId && <> · session <code>{evidence.sessionId.slice(0, 13)}…</code></>}
      {evidence.relatedMemoryId !== undefined && <> · memory <code>{evidence.relatedMemoryId.slice(0, 13)}…</code></>}
      {evidence.sourceRecordIds.length > 0 && (
        <> · records <code>{evidence.sourceRecordIds.slice(0, 3).join(', ')}</code></>
      )}
      <div className={styles.evidenceDetail}>{evidence.detail}</div>
    </li>
  );
}
