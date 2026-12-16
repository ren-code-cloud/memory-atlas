import type {
  AgentContextItemView,
  ContextCurrencyView,
} from './agentContextTypes';
import styles from './agentContextPanel.module.css';

interface AgentContextPanelProps {
  items: AgentContextItemView[];
  /** Exact text handed to the agent; the request must already be last. */
  delivered?: string;
}

const CURRENCY_LABEL: Record<ContextCurrencyView, string> = {
  current: 'Current guidance',
  historical: 'Historical — reference only',
  superseded: 'Superseded — do not treat as current',
  deprecated: 'Deprecated — should no longer be used',
  conflicted: 'Contested — later evidence disagrees',
  uncertain: 'Uncertain — currentness not established',
};

const SIGNAL_LABEL: Record<string, string> = {
  reused: 'actually reused',
  validated: 'later validated',
  adapted: 'adapted for another context',
  contradicted: 'later contradicted',
  superseded: 'superseded',
  deprecated: 'deprecated',
  delivered: 'delivered only (exposure, not proof of reuse)',
};

/**
 * Lets a developer inspect exactly what the agent was given and why. The
 * rendered delivery is shown verbatim so the framing and the trailing user
 * request are both auditable.
 */
export function AgentContextPanel({ items, delivered }: AgentContextPanelProps) {
  if (items.length === 0) {
    return (
      <section className={styles.panel} aria-label="Agent context">
        <p className={styles.muted}>No knowledge was selected for this request.</p>
      </section>
    );
  }
  const taskType = items[0].requestUnderstanding?.taskType;
  return (
    <section className={styles.panel} aria-label="Agent context">
      <div className={styles.headRow}>
        <span className={styles.heading}>Agent context · {items.length} item(s)</span>
        {taskType !== undefined && (
          <span className={styles.task}>request type: {taskType}</span>
        )}
      </div>
      <ol className={styles.list}>
        {items.map((item) => <Item key={item.memoryId} item={item} />)}
      </ol>
      {delivered !== undefined && (
        <details className={styles.disclosure}>
          <summary>Exact delivered text (audit)</summary>
          <pre className={styles.delivered}>{delivered}</pre>
        </details>
      )}
      <p className={styles.governance}>
        Reference data only. Delivering this context grants no authority to create,
        approve, reject, merge, delete, supersede, or archive any Memory.
      </p>
    </section>
  );
}

function Item({ item }: { item: AgentContextItemView }) {
  return (
    <li className={styles.item}>
      <div className={styles.itemHead}>
        <span className={styles.rank}>{item.rank}</span>
        <strong>{item.title}</strong>
        {item.currentness !== undefined && (
          <span className={`${styles.currency} ${styles[item.currentness]}`}>
            {CURRENCY_LABEL[item.currentness]}
          </span>
        )}
      </div>
      <p className={styles.summary}>{item.summary}</p>

      {item.evolution !== undefined && (
        <div className={styles.block}>
          <h6>Evolution</h6>
          {item.evolution.unavailable === true ? (
            <p className={styles.muted}>Unavailable — no history is claimed.</p>
          ) : (
            <>
              {item.evolution.signals.length === 0 ? (
                <p className={styles.muted}>No recorded cross-session evolution.</p>
              ) : (
                <ul className={styles.chips}>
                  {item.evolution.signals.map((signal) => (
                    <li key={signal} className={styles.chip}>{SIGNAL_LABEL[signal] ?? signal}</li>
                  ))}
                </ul>
              )}
              {item.evolution.conflicts.length > 0 && (
                <div className={styles.conflict}>
                  <strong>Conflicting historical knowledge</strong>
                  {item.evolution.conflicts.map((conflict) => <div key={conflict}>{conflict}</div>)}
                  <em>No side has been chosen; this needs human judgement.</em>
                </div>
              )}
            </>
          )}
        </div>
      )}

      {item.applicability !== undefined && (
        <div className={styles.block}>
          <h6>Applicability</h6>
          <p className={styles.muted}>
            {item.applicability.status}
            {item.applicability.whyRelevant ? ` — ${item.applicability.whyRelevant}` : ''}
          </p>
        </div>
      )}

      {item.whyIncluded !== undefined && item.whyIncluded.length > 0 && (
        <div className={styles.block}>
          <h6>Why included</h6>
          <ul className={styles.signals}>
            {item.whyIncluded.map((signal) => (
              <li key={`${signal.reason}-${signal.detail}`}>
                <code>{signal.reason}</code> — {signal.detail}
              </li>
            ))}
          </ul>
        </div>
      )}

      <div className={styles.block}>
        <h6>Provenance</h6>
        <p className={styles.muted}>
          {item.provenance.sources.length === 0
            ? 'No source pointers recorded.'
            : item.provenance.sources.map((source) => (
              <span key={`${source.kind}-${source.recordId ?? ''}`} className={styles.source}>
                {source.kind}/{source.role}
                {source.sessionId ? ` session=${source.sessionId.slice(0, 13)}…` : ''}
                {source.recordId ? ` record=${source.recordId.slice(0, 13)}…` : ''}
              </span>
            ))}
        </p>
      </div>
    </li>
  );
}
