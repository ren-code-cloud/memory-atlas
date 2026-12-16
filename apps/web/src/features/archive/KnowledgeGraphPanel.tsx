import type { KnowledgeGraphSnapshotView } from './knowledgeGraphTypes';
import styles from './knowledgeGraphPanel.module.css';

interface KnowledgeGraphPanelProps {
  snapshot: KnowledgeGraphSnapshotView;
}

const CURRENCY: Record<string, string> = {
  active: 'active',
  superseded: 'superseded',
  invalidated: 'invalidated',
  archived: 'archived',
};

/**
 * Graph-oriented Explorer view. Every claim is evidence-backed and text-first:
 * the structure must be understandable WITHOUT a picture, so paths, edge
 * origins, and epistemic states are all spelled out.
 */
export function KnowledgeGraphPanel({ snapshot }: KnowledgeGraphPanelProps) {
  const { traversal, contradictions, clusters, dependencies, patterns, lineage } = snapshot;
  return (
    <section className={styles.panel} aria-label="Knowledge graph">
      <div className={styles.headRow}>
        <span className={styles.heading}>Knowledge graph</span>
        <span className={styles.stat}>
          {traversal.nodes.length} nodes · {traversal.edges.length} edges · depth {traversal.depth}
        </span>
        <span className={`${styles.epistemic} ${styles[traversal.epistemicStatus]}`}>
          {traversal.epistemicStatus}
        </span>
      </div>

      {traversal.truncated && (
        <p className={styles.limited}>
          GRAPH EXPANSION LIMITED — {traversal.omittedNodes} node(s) were not expanded within the
          declared bounds (maxDepth {traversal.limits.maxDepth}, maxNodes {traversal.limits.maxNodes},
          maxEdges {traversal.limits.maxEdges}, maxPaths {traversal.limits.maxPaths}).
        </p>
      )}

      <details className={styles.disclosure} open>
        <summary>Seeds</summary>
        <ul className={styles.list}>
          {snapshot.seedIds.map((id) => <li key={id}><code>{id}</code></li>)}
        </ul>
      </details>

      <details className={styles.disclosure} open={traversal.paths.length > 0}>
        <summary>How nodes are connected ({traversal.paths.length} path(s))</summary>
        {traversal.paths.length === 0
          ? <p className={styles.muted}>No connected knowledge was found within the bounds.</p>
          : (
            <ul className={styles.paths}>
              {traversal.paths.map((path) => (
                <li key={`${path.toId}-${path.depth}`}>
                  <code>{path.toId}</code> <span className={styles.depth}>depth {path.depth}</span>
                  <div className={styles.pathChain}>
                    {path.steps.map((step) => (
                      <span key={step.edgeId} className={styles.step}>
                        {step.edgeType}
                        <em>[{step.origin}]</em>
                      </span>
                    ))}
                  </div>
                  <p className={styles.why}>{path.summary}</p>
                </li>
              ))}
            </ul>
          )}
      </details>

      <details className={styles.disclosure} open>
        <summary>Nodes ({traversal.nodes.length})</summary>
        <ul className={styles.list}>
          {traversal.nodes.map((node) => (
            <li key={node.id}>
              <code>{node.id}</code>
              <span className={styles.nodeType}>{node.nodeType}</span>
              {node.status !== undefined && (
                <span className={`${styles.status} ${styles[CURRENCY[node.status] ?? 'active']}`}>
                  {node.status}
                </span>
              )}
              <div className={styles.nodeTitle}>{node.title}</div>
              <div className={styles.nodeProv}>
                provenance: {node.provenance.sourceCount} source(s),
                {' '}{node.provenance.sessionIds.length} session(s)
              </div>
            </li>
          ))}
        </ul>
      </details>

      {lineage.length > 0 && (
        <details className={styles.disclosure}>
          <summary>Lineage ({lineage.length})</summary>
          <ul className={styles.list}>
            {lineage.map((entry) => (
              <li key={`${entry.rootMemoryId}-${entry.currentNodeId}`}>
                <code>{entry.rootMemoryId ?? 'unknown root'}</code>
                {' → '}
                <code>{entry.currentNodeId ?? 'unknown'}</code>
                {entry.ambiguousRoot && <em className={styles.ambiguous}>ambiguous root — none chosen</em>}
                <ul className={styles.nested}>
                  {entry.transitions.map((transition) => (
                    <li key={transition.edgeId}>
                      {transition.transition}: {transition.fromId} → {transition.toId ?? 'n/a'}
                      <div className={styles.why}>{transition.explanation}</div>
                    </li>
                  ))}
                </ul>
              </li>
            ))}
          </ul>
        </details>
      )}

      {contradictions.conflictEdges.length > 0 && (
        <details className={styles.disclosure} open>
          <summary>Contradictions ({contradictions.unresolvedCount})</summary>
          <p className={styles.conflictNote}>{contradictions.explanation}</p>
          <ul className={styles.list}>
            {contradictions.conflictEdges.map((edge) => (
              <li key={edge.id}>
                <code>{edge.fromId}</code> contradicts <code>{edge.toId}</code>
                <div className={styles.why}>{edge.explanation}</div>
              </li>
            ))}
          </ul>
        </details>
      )}

      {dependencies.length > 0 && (
        <details className={styles.disclosure}>
          <summary>Dependencies ({dependencies.length})</summary>
          <ul className={styles.list}>
            {dependencies.map((dependency) => (
              <li key={`${dependency.fromId}-${dependency.toId}`}>
                <code>{dependency.fromId}</code> depends_on <code>{dependency.toId}</code>
                <div className={styles.why}>{dependency.explanation}</div>
              </li>
            ))}
          </ul>
        </details>
      )}

      {clusters.length > 0 && (
        <details className={styles.disclosure}>
          <summary>Clusters ({clusters.length})</summary>
          <ul className={styles.list}>
            {clusters.map((cluster) => (
              <li key={cluster.clusterId}>
                <strong>{cluster.label}</strong>
                <span className={styles.epistemic}>{cluster.epistemicStatus}</span>
                <ul className={styles.nested}>
                  {cluster.signals.map((signal) => (
                    <li key={`${signal.signal}-${signal.detail}`}>
                      {signal.signal}: {signal.detail} ({signal.memberIds.length} member(s))
                    </li>
                  ))}
                </ul>
              </li>
            ))}
          </ul>
        </details>
      )}

      {patterns.length > 0 && (
        <details className={styles.disclosure}>
          <summary>Observed patterns ({patterns.length})</summary>
          <ul className={styles.list}>
            {patterns.map((pattern) => (
              <li key={pattern.patternId}>
                {pattern.shape.join(' → ')} ×{pattern.occurrences}
                <span className={styles.epistemic}>{pattern.epistemicStatus}</span>
                <div className={styles.why}>{pattern.explanation}</div>
              </li>
            ))}
          </ul>
        </details>
      )}

      <div className={styles.statRow}>
        <span>seeds {snapshot.statistics.seedCount}</span>
        <span>visited {snapshot.statistics.nodesVisited}</span>
        <span>edges {snapshot.statistics.edgesVisited}</span>
        <span>paths {snapshot.statistics.pathCount}</span>
        <span>queries {snapshot.statistics.queries}</span>
      </div>
      <p className={styles.governance}>{snapshot.governance}</p>
    </section>
  );
}
