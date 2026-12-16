/**
 * PHASE 15 — Advanced Knowledge Graph & Intelligence.
 *
 * A DERIVED, BOUNDED, EXPLAINABLE intelligence layer over evidence that
 * already exists in PostgreSQL. It is not a graph database and it does not
 * persist anything: every call rebuilds the view from current stored data, so
 * the graph can never be stale.
 *
 * Guarantees enforced here:
 *  - Every edge is either STORED (Phase 8 relationship / Phase 13 evolution /
 *    real provenance) or DERIVED (arithmetic over stored edges). Derived edges
 *    are labelled `derived`; they are never presented as stored facts.
 *  - Traversal is bounded by depth, node, edge, and path limits. When a limit
 *    is reached the result says so (`truncated`) rather than silently trimming.
 *  - Cycles terminate; a node is never expanded twice.
 *  - Contradiction is NEVER propagated: only direct contradicting edges appear.
 *  - No method here can write. The read port exposes no write operation.
 */
import { createHash } from 'node:crypto';
import { AI_CONFIDENCE_CEILING, RELATIONSHIP_META } from '../../../../src/domain';
import type { RelationshipType } from '../../../../src/domain';
import type {
  ContradictionNetwork,
  DependencyCandidate,
  GraphEdgeType,
  GraphEpistemicStatus,
  GraphStatistics,
  GraphTraversalLimits,
  KnowledgeCluster,
  KnowledgeGraphEdge,
  KnowledgeGraphNode,
  KnowledgeGraphOptions,
  KnowledgeGraphPath,
  KnowledgeGraphReadPort,
  KnowledgeGraphSnapshot,
  KnowledgeLineage,
  KnowledgeLineageTransition,
  KnowledgePattern,
} from '../ports';

// --- Conservative defaults ----------------------------------------------------
export const GRAPH_DEFAULT_MAX_DEPTH = 2;
export const GRAPH_MAX_DEPTH = 3;
export const GRAPH_DEFAULT_MAX_NODES = 40;
export const GRAPH_MAX_NODES = 200;
export const GRAPH_DEFAULT_MAX_EDGES = 80;
export const GRAPH_MAX_EDGES = 400;
export const GRAPH_DEFAULT_MAX_PATHS = 40;
export const GRAPH_MAX_PATHS = 200;

export const GOVERNANCE_NOTICE =
  'Graph intelligence is derived and advisory. It does not create, approve, reject, merge, ' +
  'delete, supersede, archive, or resolve any canonical Memory or relationship.';

/**
 * Expansion policy. Explicit and testable — not a hidden ranking.
 *  - `similar_to` is excluded by DEFAULT: it is the highest-volume, lowest-signal
 *    edge and would swamp a real traversal.
 *  - `duplicate` is never an expansion edge: following duplicates would inflate
 *    the graph with near-identical nodes and prove nothing.
 */
export const GRAPH_EXPANSION_POLICY: Record<string, 'high' | 'normal' | 'excluded'> = {
  supersedes: 'high',
  contradicts: 'high',
  depends_on: 'high',
  solved_by: 'high',
  caused_by: 'high',
  part_of: 'high',
  continued_from: 'high',
  references: 'normal',
  related_to: 'normal',
  reused: 'high',
  validated: 'high',
  adapted: 'high',
  extended: 'high',
  introduced: 'normal',
  deprecated: 'normal',
  originated_from: 'normal',
  recorded_in: 'normal',
  similar_to: 'excluded',
};

export function resolveLimits(options: KnowledgeGraphOptions): GraphTraversalLimits {
  return {
    maxDepth: clamp(options.maxDepth, 0, GRAPH_MAX_DEPTH, GRAPH_DEFAULT_MAX_DEPTH),
    maxNodes: clamp(options.maxNodes, 1, GRAPH_MAX_NODES, GRAPH_DEFAULT_MAX_NODES),
    maxEdges: clamp(options.maxEdges, 1, GRAPH_MAX_EDGES, GRAPH_DEFAULT_MAX_EDGES),
    maxPaths: clamp(options.maxPaths, 1, GRAPH_MAX_PATHS, GRAPH_DEFAULT_MAX_PATHS),
  };
}

function clamp(value: number | undefined, min: number, max: number, fallback: number): number {
  if (value === undefined || !Number.isFinite(value)) return fallback;
  return Math.min(Math.max(Math.floor(value), min), max);
}

export class KnowledgeGraphService {
  constructor(private readonly reader: KnowledgeGraphReadPort) {}

  /**
   * Builds the whole graph view for a bounded set of SEEDS. Seeds come from
   * Phase 14 retrieval; the graph EXPANDS from them and never replaces them.
   */
  async snapshot(seedIds: string[], options: KnowledgeGraphOptions = {}): Promise<KnowledgeGraphSnapshot> {
    const limits = resolveLimits(options);
    const corpus = options.corpus ?? 'canonical';
    const excluded = new Set<GraphEdgeType>(options.excludeEdgeTypes ?? ['similar_to' as GraphEdgeType]);
    const queries = { count: 0 };
    const seeds = [...new Set(seedIds)].slice(0, limits.maxNodes);

    const adjacency = new Map<string, KnowledgeGraphEdge[]>();
    void adjacency; // reserved; traversal state lives in the BFS frontier
    const visited = new Set<string>();
    const paths: KnowledgeGraphPath[] = [];
    const collected: KnowledgeGraphEdge[] = [];
    let truncated = false;
    let omittedNodes = 0;

    // --- BFS from the seeds, one frontier level at a time ---------------------
    let frontier = seeds.map((id) => ({ id, steps: [] as KnowledgeGraphPath['steps'] }));
    let depth = 0;

    while (frontier.length > 0 && depth < limits.maxDepth) {
      const next: typeof frontier = [];
      for (const entry of frontier) {
        if (visited.has(entry.id)) continue; // cycle guard: expand each node once
        visited.add(entry.id);
        if (visited.size > limits.maxNodes) {
          omittedNodes += 1;
          truncated = true;
          continue;
        }
        queries.count += 2;
        const edges = await this.edgesFor(entry.id, options, excluded);
        for (const edge of edges) {
          if (collected.length >= limits.maxEdges) {
            truncated = true;
            continue;
          }
          collected.push(edge);
          const other = edge.fromId === entry.id ? edge.toId : edge.fromId;
          if (visited.has(other)) continue;
          const steps = [...entry.steps, {
            edgeId: edge.id,
            edgeType: edge.edgeType,
            origin: edge.origin,
            explanation: edge.explanation,
          }];
          if (paths.length < limits.maxPaths) {
            paths.push({
              toId: other,
              depth: depth + 1,
              steps,
              summary: pathSummary(entry.id, other, steps),
            });
          } else {
            truncated = true;
          }
          next.push({ id: other, steps });
        }
      }
      frontier = next;
      depth += 1;
    }

    // --- Hydrate the nodes actually reached -----------------------------------
    // Seeds are ALWAYS part of the view, even at depth 0 where the BFS body
    // never runs — otherwise a depth-0 query would return an empty graph.
    queries.count += 1;
    const reachedIds = [...seeds, ...visited, ...collected.flatMap((edge) => [edge.fromId, edge.toId])]
      .filter((id, index, all) => all.indexOf(id) === index)
      .filter((id) => !id.startsWith('session:'))
      .slice(0, limits.maxNodes);
    const hydrated = await this.reader.hydrate(reachedIds, limits.maxNodes);
    // THE single snapshot-scope rule (Phase 15 remediation): corpus and
    // project boundaries are enforced on the READ side; every downstream layer
    // consumes the SAME scoped sets, so an edge can never survive whose
    // endpoint cannot legitimately appear in the graph.
    const scopedHydrated = hydrated.filter((entry) => nodeInSnapshotScope(entry, corpus, options.projectId));
    const nodes = this.toNodes(scopedHydrated);

    // Session nodes come from REAL provenance only.
    if (options.includeSessions !== false) {
      queries.count += 1;
      const sessionIds = [...new Set(scopedHydrated.flatMap((entry) => entry.sessionIds))].slice(0, limits.maxNodes);
      const sessions = await this.reader.hydrateSessions(sessionIds, limits.maxNodes);
      const scopedSessions = sessions.filter((session) =>
        options.projectId === undefined || session.projectId === options.projectId);
      for (const session of scopedSessions) nodes.push({
        id: `session:${session.id}`,
        nodeType: 'session',
        title: session.title,
        summary: `Archived session started ${session.startedAt}`,
        projectId: session.projectId,
        corpus: 'canonical',
        startedAt: session.startedAt,
        provenance: { sourceCount: 0, sessionIds: [session.id] },
      });
      // Provenance edges: every Memory is recorded in its real origin sessions.
      for (const entry of scopedHydrated) {
        for (const sessionId of entry.sessionIds) {
          if (collected.length >= limits.maxEdges) { truncated = true; break; }
          collected.push({
            id: edgeId('recorded_in', entry.id, sessionId),
            fromId: entry.id,
            toId: `session:${sessionId}`,
            edgeType: 'recorded_in',
            origin: 'provenance',
            direction: 'directional',
            epistemicStatus: 'observed',
            explanation: `recorded in session ${sessionId} (real Memory provenance)`,
            evidence: [{ kind: 'memory_source', id: sessionId, detail: 'memory_sources.session_id' }],
            observedAt: entry.createdAt,
          });
        }
      }
    }

    // Scope-consistent snapshot (Phase 15 remediation): an edge whose endpoint
    // is not a visible member of the snapshot scope is NOT part of the graph.
    // Likewise a path whose target is not visible. Scope filtering is
    // governance; it is never reported as traversal truncation (the truncated
    // and omittedNodes accounting above reflects only the bounded traversal).
    const scopedNodeIds = new Set(nodes.map((node) => node.id));
    const scopedEdges = collected.filter((edge) => scopedNodeIds.has(edge.fromId) && scopedNodeIds.has(edge.toId));
    const scopedPaths = paths.filter((path) => scopedNodeIds.has(path.toId));

    // --- Intelligence layers ---------------------------------------------------
    queries.count += 1;
    const lineage = this.buildLineage(scopedHydrated, scopedEdges);
    const contradictions = this.buildContradictionNetwork(nodes, scopedEdges);
    const clusters = this.buildClusters(scopedHydrated, scopedEdges, options.projectId);
    const dependencies = this.buildDependencies(scopedHydrated, scopedEdges);
    const patterns = this.buildPatterns(scopedHydrated, scopedEdges);

    const statistics: GraphStatistics = {
      seedCount: seeds.length,
      nodesVisited: nodes.length,
      edgesVisited: scopedEdges.length,
      pathCount: scopedPaths.length,
      omittedNodes,
      queries: queries.count,
    };

    const epistemicStatus: GraphEpistemicStatus =
      contradictions.conflictEdges.length > 0 ? 'conflicted'
        : truncated ? 'derived'
          : 'observed';

    return {
      generatedAt: new Date().toISOString(),
      seedIds: seeds,
      scope: { projectId: options.projectId ?? null, corpus },
      traversal: {
        seedIds: seeds,
        nodes,
        edges: scopedEdges,
        paths: scopedPaths,
        depth,
        omittedNodes,
        truncated,
        limits,
        epistemicStatus,
      },
      lineage,
      contradictions,
      clusters,
      dependencies,
      patterns,
      statistics,
      limits,
      governance: GOVERNANCE_NOTICE,
    };
  }

  /**
   * Edges incident to one node. Every edge is traceable to a STORED row:
   * a Phase 8 relationship, a Phase 13 evolution event, or real provenance.
   */
  private async edgesFor(
    nodeId: string,
    _options: KnowledgeGraphOptions,
    excluded: Set<GraphEdgeType>,
  ): Promise<KnowledgeGraphEdge[]> {
    const edges: KnowledgeGraphEdge[] = [];

    // --- A. Phase 8 stored relationships -------------------------------------
    const relationships = await this.reader.neighbors(nodeId, 50);
    for (const relationship of relationships) {
      if (excluded.has(relationship.type as GraphEdgeType)) continue;
      const symmetric = (RELATIONSHIP_META[relationship.type as RelationshipType]?.symmetric ?? true);
      edges.push({
        id: edgeId('rel', relationship.relationshipId, nodeId),
        fromId: relationship.fromId,
        toId: relationship.toId,
        edgeType: relationship.type as GraphEdgeType,
        origin: 'stored_relationship',
        // The asserting origin rides structurally so downstream governance can
        // distinguish a human/system assertion from an AI suggestion without
        // parsing explanations.
        relationshipOrigin: relationship.origin,
        direction: symmetric ? 'symmetric' : 'directional',
        // A stored relationship is observed; an AI-suggested one is still a
        // stored row, so it stays `observed` but carries its real confidence.
        epistemicStatus: 'observed',
        explanation:
          `connected by the stored phase8 "${relationship.type}" relationship ` +
          `(asserted by ${relationship.origin}, confidence ${relationship.confidence})`,
        evidence: [{
          kind: 'memory_relationship',
          id: relationship.relationshipId,
          detail: `memory_relationships row (origin=${relationship.origin})`,
        }],
        confidence: Math.min(relationship.confidence, AI_CONFIDENCE_CEILING),
        observedAt: relationship.createdAt,
      });
    }

    // --- B. Phase 13 temporal evolution --------------------------------------
    const evolution = await this.reader.evolutionEdges(nodeId, 25);
    for (const event of evolution) {
      const other = event.toId ?? nodeId;
      if (other === nodeId && event.eventType !== 'introduced') continue;
      // An event with no evidence is not a connection. Phase 13 emits an
      // evidence-free `introduced` event when provenance cannot be resolved
      // (status `unknown`); drawing that as an edge would assert a link the
      // system cannot prove. Unknown stays unknown — by having NO edge.
      if (event.evidence.length === 0) continue;
      edges.push({
        id: edgeId('evo', event.eventType, nodeId, other),
        fromId: nodeId,
        toId: other,
        edgeType: event.eventType as GraphEdgeType,
        origin: 'evolution',
        direction: 'directional',
        epistemicStatus: event.eventType === 'contradicted' ? 'conflicted' : 'observed',
        explanation: `phase13 ${event.eventType} event: ${event.detail}`,
        evidence: event.evidence.map((entry) => ({
          kind: entry.kind,
          id: entry.id,
          detail: entry.detail,
        })),
        ...(event.observedAt !== null ? { observedAt: event.observedAt } : {}),
      });
    }

    return edges;
  }

  private toNodes(
    hydrated: Awaited<ReturnType<KnowledgeGraphReadPort['hydrate']>>,
  ): KnowledgeGraphNode[] {
    // Scope filtering happens in the caller (see nodeInSnapshotScope), so this
    // stays a pure projection and every downstream layer shares one scope rule.
    return hydrated
      .map((entry) => ({
        id: entry.id,
        nodeType: 'memory' as const,
        title: entry.title,
        summary: entry.summary,
        status: entry.status,
        projectId: entry.projectId,
        corpus: entry.corpus,
        provenance: { sourceCount: entry.sourceCount, sessionIds: [...entry.sessionIds].sort() },
      }))
      .sort((left, right) => left.id.localeCompare(right.id));
  }

  /**
   * Lineage follows EVIDENCE-EDGED transitions only. Age is never used: a newer
   * Memory does not supersede an older one without an explicit edge.
   */
  buildLineage(
    hydrated: Awaited<ReturnType<KnowledgeGraphReadPort['hydrate']>>,
    edges: KnowledgeGraphEdge[],
  ): KnowledgeLineage[] {
    const byId = new Map(hydrated.map((entry) => [entry.id, entry]));
    const transitionFor: Partial<Record<GraphEdgeType, KnowledgeLineageTransition>> = {
      extended: 'extension',
      adapted: 'adaptation',
      reused: 'reuse',
      validated: 'validation',
      // BOTH spellings are evidence: 'supersedes' is the stored Phase 8
      // relationship, 'superseded' is the Phase 13 observed event.
      supersedes: 'supersession',
      superseded: 'supersession',
      deprecated: 'deprecation',
      introduced: 'origin',
    };

    return hydrated.map((memory) => {
      const outgoing = edges.filter((edge) => edge.fromId === memory.id && transitionFor[edge.edgeType] !== undefined);
      // Roots = memories nothing points at through an evidence-backed edge.
      const hasIncoming = edges.some((edge) =>
        edge.toId === memory.id && transitionFor[edge.edgeType] !== undefined);
      const roots = edges.filter((edge) =>
        edge.fromId === memory.id && transitionFor[edge.edgeType] === 'origin');
      const ambiguousRoot = hasIncoming && roots.length > 1;

      const transitions = outgoing
        .map((edge) => ({
          fromId: edge.fromId,
          toId: edge.toId,
          transition: transitionFor[edge.edgeType] as KnowledgeLineageTransition,
          edgeId: edge.id,
          explanation: edge.explanation,
        }))
        .sort((left, right) => left.transition.localeCompare(right.transition) || left.toId.localeCompare(right.toId));

      // "current" = the newest node reachable by a supersession/deprecation chain.
      const supersessions = transitions.filter((entry) => entry.transition === 'supersession');
      const currentNodeId = supersessions.length > 0
        ? supersessions[supersessions.length - 1].toId
        : memory.id;

      return {
        rootMemoryId: byId.has(memory.id) ? (hasIncoming ? null : memory.id) : memory.id,
        currentNodeId: currentNodeId === memory.id || byId.has(currentNodeId) ? currentNodeId : null,
        transitions,
        conflicts: [],
        ambiguousRoot,
        epistemicStatus: transitions.length > 0 ? 'derived' as const : 'unknown' as const,
      };
    });
  }

  /**
   * Contradiction is DIRECT-ONLY. `A contradicts B` never implies A
   * contradicts everything B relates to; propagation would invent conflicts.
   */
  buildContradictionNetwork(
    nodes: KnowledgeGraphNode[],
    edges: KnowledgeGraphEdge[],
  ): ContradictionNetwork {
    const conflictEdges = edges.filter(
      (edge) => edge.edgeType === 'contradicts' || edge.epistemicStatus === 'conflicted',
    );
    const ids = new Set<string>();
    for (const edge of conflictEdges) { ids.add(edge.fromId); ids.add(edge.toId); }
    return {
      nodes: nodes.filter((node) => ids.has(node.id)),
      conflictEdges,
      unresolvedCount: conflictEdges.length,
      projects: [...new Set(nodes.filter((node) => ids.has(node.id)).map((node) => node.projectId ?? 'global'))].sort(),
      propagation: 'direct_only',
      explanation:
        'Only directly asserted contradictions are shown. No conflict is propagated to related ' +
        'knowledge, and no side is chosen — a human decision is required.',
    };
  }

  /**
   * Clusters use only deterministic, explainable signals. Every member can
   * answer "why am I in this cluster?".
   */
  buildClusters(
    hydrated: Awaited<ReturnType<KnowledgeGraphReadPort['hydrate']>>,
    edges: KnowledgeGraphEdge[],
    projectId: string | null | undefined,
  ): KnowledgeCluster[] {
    const inScope = hydrated.filter(
      (entry) => projectId === undefined || entry.projectId === projectId,
    );
    if (inScope.length < 2) return [];

    // Single-link grouping over the deterministic signals. Bounded by input size.
    const parent = new Map<string, string>();
    const find = (id: string): string => {
      let root = id;
      while (parent.get(root) !== root && parent.get(root) !== undefined) root = parent.get(root) as string;
      return root;
    };
    for (const entry of inScope) parent.set(entry.id, entry.id);
    for (const entry of inScope) {
      for (const other of inScope) {
        if (entry.id >= other.id) continue;
        if (sharesSignal(entry, other)) {
          const a = find(entry.id);
          const b = find(other.id);
          if (a !== b) parent.set(a, b);
        }
      }
    }

    const groups = new Map<string, typeof inScope>();
    for (const entry of inScope) {
      const root = find(entry.id);
      const bucket = groups.get(root) ?? [];
      bucket.push(entry);
      groups.set(root, bucket);
    }

    const connected = new Set(edges.map((edge) => `${edge.fromId}|${edge.toId}`));
    return [...groups.values()]
      .filter((group) => group.length >= 2)
      .map((group) => {
        const memberIds = group.map((entry) => entry.id).sort();
        const signals: KnowledgeCluster['signals'] = [];
        const sharedTags = intersectAll(group.map((entry) => entry.tags));
        if (sharedTags.length > 0) {
          signals.push({
            signal: 'shared_technology',
            detail: `all members carry tag(s) ${sharedTags.slice(0, 3).join(', ')}`,
            memberIds,
          });
        }
        if (group.every((entry) => entry.projectId !== null) &&
            new Set(group.map((entry) => entry.projectId)).size === 1) {
          signals.push({
            signal: 'same_project',
            detail: `all members in project ${group[0].projectId}`,
            memberIds,
          });
        }
        const linked = memberIds.filter((id) => memberIds.some((other) => other !== id && connected.has(`${id}|${other}`)));
        if (linked.length > 1) {
          signals.push({
            signal: 'relationship',
            detail: `${linked.length} member(s) are joined by a stored relationship`,
            memberIds: linked,
          });
        }
        if (signals.length === 0) {
          signals.push({ signal: 'same_project', detail: 'grouped by scope', memberIds });
        }
        return {
          clusterId: `cluster-${createHash('sha256').update(memberIds.join('\n')).digest('hex').slice(0, 16)}`,
          label: group[0].title.split(/[:—]/)[0].slice(0, 60).trim() || 'Knowledge cluster',
          members: memberIds,
          signals,
          // Clustering is arithmetic over stored facts, not a stored fact itself.
          epistemicStatus: 'derived' as const,
        };
      })
      .sort((left, right) => left.clusterId.localeCompare(right.clusterId));
  }

  /**
   * Dependencies require an explicit relationship or evolution evidence.
   * Merely mentioning the same technology is NOT a dependency.
   */
  buildDependencies(
    hydrated: Awaited<ReturnType<KnowledgeGraphReadPort['hydrate']>>,
    edges: KnowledgeGraphEdge[],
  ): DependencyCandidate[] {
    const byId = new Map(hydrated.map((entry) => [entry.id, entry]));
    const out: DependencyCandidate[] = [];
    for (const edge of edges) {
      if (edge.edgeType !== 'depends_on' && edge.edgeType !== 'part_of' && edge.edgeType !== 'continued_from') {
        continue;
      }
      if (!byId.has(edge.fromId) || !byId.has(edge.toId)) continue;
      out.push({
        fromId: edge.fromId,
        toId: edge.toId,
        evidenceKind: 'explicit_relationship',
        evidence: edge.evidence.map((entry) => entry.id),
        epistemicStatus: 'observed',
        explanation: `explicit stored "${edge.edgeType}" relationship — not inferred from shared technology`,
      });
    }
    // Explicitly NOT emitted: shared-technology "dependencies". Documented here so
    // the absence is a decision, not an oversight.
    void byId;
    return out.sort((left, right) =>
      left.fromId.localeCompare(right.fromId) || left.toId.localeCompare(right.toId));
  }

  /**
   * Patterns are SEQUENCES of real edge types observed in the stored graph.
   * Each is labelled `observed`; nothing is generalised into a rule.
   */
  buildPatterns(
    hydrated: Awaited<ReturnType<KnowledgeGraphReadPort['hydrate']>>,
    edges: KnowledgeGraphEdge[],
  ): KnowledgePattern[] {
    const byId = new Map(hydrated.map((entry) => [entry.id, entry]));
    const counts = new Map<string, string[]>();
    for (const edge of edges) {
      if (!byId.has(edge.fromId) || !byId.has(edge.toId)) continue;
      if (!['depends_on', 'caused_by', 'solved_by', 'part_of', 'supersedes', 'contradicts'].includes(edge.edgeType)) continue;
      const key = edge.edgeType;
      const bucket = counts.get(key) ?? [];
      bucket.push(`${edge.fromId}->${edge.toId}`);
      counts.set(key, bucket);
    }
    return [...counts.entries()]
      .map(([shape, occurrences]) => ({
        patternId: `pattern-${createHash('sha256').update(shape).digest('hex').slice(0, 12)}`,
        shape: [shape],
        memberIds: [...new Set(occurrences.flatMap((entry) => entry.split('->')))].sort(),
        // Observed: these edges exist as stored rows. No generalisation.
        epistemicStatus: 'observed' as const,
        explanation: `observed ${occurrences.length} stored "${shape}" relationship(s); this is a description, not an architectural rule`,
        occurrences: occurrences.length,
      }))
      .sort((left, right) => left.patternId.localeCompare(right.patternId));
  }
}

function sharesSignal(left: { tags: string[]; projectId: string | null }, right: { tags: string[]; projectId: string | null }): boolean {
  const leftTags = new Set(left.tags);
  if (right.tags.some((tag) => leftTags.has(tag))) return true;
  return left.projectId !== null && left.projectId === right.projectId;
}

function intersectAll(lists: string[][]): string[] {
  if (lists.length === 0) return [];
  return [...new Set(lists[0])]
    .filter((value) => lists.every((list) => list.includes(value)))
    .sort();
}

/**
 * THE single snapshot-scope rule (Phase 15 remediation): a hydrated Memory is
 * a visible member of the snapshot only when its corpus and (when the
 * snapshot is project-scoped) its project match. Every downstream layer —
 * nodes, edges, paths, lineage, contradictions, clusters, dependencies,
 * patterns — consumes the SAME rule, so an edge can never survive whose
 * endpoint cannot legitimately appear in the graph.
 */
export function nodeInSnapshotScope(
  entry: { corpus?: string | null; projectId: string | null },
  corpus: 'canonical' | 'fixture' | 'all',
  projectId: string | null | undefined,
): boolean {
  if (corpus !== 'all' && (entry.corpus ?? 'canonical') !== corpus) return false;
  if (projectId !== undefined && entry.projectId !== projectId) return false;
  return true;
}

/** "Session C is connected through Memory B, which extends the seed A." */
function pathSummary(seedId: string, toId: string, steps: KnowledgeGraphPath['steps']): string {
  if (steps.length === 0) return `${seedId} (seed)`;
  const chain = steps.map((step) => `${step.edgeType} [${step.origin}]`).join(' then ');
  return `${toId} is connected to seed ${seedId} via ${chain}. ${steps[steps.length - 1].explanation}`;
}

/** Deterministic, content-addressed edge identity. */
export function edgeId(prefix: string, ...parts: string[]): string {
  return `edge-${prefix}-${createHash('sha256').update(parts.join('\n'), 'utf8').digest('hex').slice(0, 16)}`;
}
