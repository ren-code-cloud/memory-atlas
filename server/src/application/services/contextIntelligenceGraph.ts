/**
 * PHASE 15 — graph-to-context adapter.
 *
 * Turns a bounded graph snapshot into the small, explainable summary that rides
 * with a Phase 14 context item. The agent never receives the whole graph.
 */
import type { ContextGraphSummary } from '../ports';
import type { MemoryRelationship } from '../../../../src/domain';
import { influencesDefaultRetrieval } from '../../../../src/domain';
import { GRAPH_CONTEXT_MAX_DEPTH, GRAPH_CONTEXT_MAX_CONNECTIONS } from './contextCompilationService';
import { GOVERNANCE_NOTICE } from './knowledgeGraphService';

export { GRAPH_CONTEXT_MAX_DEPTH, GRAPH_CONTEXT_MAX_CONNECTIONS, GOVERNANCE_NOTICE };

export interface GraphContextSource {
  summarizeFor(memoryId: string, options: { maxDepth: number }): Promise<ContextGraphSummary>;
}

/**
 * PHASE 15 REMEDIATION (P1-A): the documented ai_suggested threshold
 * (< 0.6 excluded from default retrieval/context expansion) is enforced HERE —
 * at the boundary where the graph meets agent context — via the EXISTING
 * domain policy (influencesDefaultRetrieval). The gate reads the asserting
 * origin carried structurally on the graph edge (relationshipOrigin), never
 * the graph-edge origin ('stored_relationship' covers every Phase 8 edge
 * regardless of who asserted it). Stored edges of every origin keep flowing
 * to the standalone graph API untouched; only DEFAULT context expansion is
 * governed. Low-confidence AI edges are never deleted, never mutated, and
 * remain inspectable through the governed graph endpoint.
 */
export function defaultGraphExpansionEligible(edge: { relationshipOrigin?: string; confidence?: number }): boolean {
  // Evolution/provenance edges are not Phase 8 relationship assertions at all;
  // the threshold policy governs ai_suggested relationship expansion only.
  if (edge.relationshipOrigin !== 'ai_suggested') return true;
  const confidence = typeof edge.confidence === 'number' ? edge.confidence : Number.NaN;
  return influencesDefaultRetrieval({ origin: 'ai_suggested', confidence } as MemoryRelationship);
}

/**
 * Builds the per-item graph summary. Deliberately fails SOFT: a graph problem
 * must never remove knowledge the agent would otherwise receive.
 */
export class KnowledgeGraphContextSource implements GraphContextSource {
  constructor(
    private readonly snapshotFor: (seedIds: string[], options: { maxDepth: number }) => Promise<{
      traversal: {
        nodes: Array<{ id: string }>;
        edges: Array<{ id: string; fromId: string; toId: string; edgeType: string; origin: string; relationshipOrigin?: string; confidence?: number; epistemicStatus: string; explanation: string }>;
        depth: number;
        truncated: boolean;
        omittedNodes: number;
      };
      lineage: Array<{
        rootMemoryId: string | null;
        currentNodeId: string | null;
        transitions?: Array<{ fromId: string; toId: string | null; transition: string; edgeId: string }>;
      }>;
      contradictions: { conflictEdges: Array<{ fromId: string; toId: string; edgeType: string; origin: string; relationshipOrigin?: string; confidence?: number }> };
      clusters: Array<{ clusterId: string; members: string[] }>;
    }>,
  ) {}

  async summarizeFor(memoryId: string, options: { maxDepth: number }): Promise<ContextGraphSummary> {
    const snapshot = await this.snapshotFor([memoryId], options);
    const traversal = snapshot.traversal;
    const seedIds = new Set([memoryId]);
    // Governance: only edges eligible for default expansion may become
    // delivered connections or count toward delivered contradiction evidence.
    const eligibleEdges = traversal.edges.filter(defaultGraphExpansionEligible);
    const eligibleEdgeIds = new Set(eligibleEdges.map((edge) => edge.id));
    const connections = eligibleEdges
      .filter((edge) => edge.fromId === memoryId || edge.toId === memoryId)
      .filter((edge) => edge.fromId !== edge.toId)
      .map((edge) => ({
        toId: edge.fromId === memoryId ? edge.toId : edge.fromId,
        edgeType: edge.edgeType,
        origin: edge.origin,
        explanation: edge.explanation,
        epistemicStatus: edge.epistemicStatus as ContextGraphSummary['connections'][number]['epistemicStatus'],
      }))
      .slice(0, GRAPH_CONTEXT_MAX_CONNECTIONS);

    const lineage = snapshot.lineage.find((entry) => entry.rootMemoryId === memoryId || entry.currentNodeId === memoryId);
    const clusters = snapshot.clusters.filter((cluster) => cluster.members.includes(memoryId));

    return {
      connectedCount: Math.max(0, traversal.nodes.filter((node) => !seedIds.has(node.id)).length),
      edgeCount: traversal.edges.length,
      depth: traversal.depth,
      truncated: traversal.truncated,
      omittedNodes: traversal.omittedNodes,
      connections,
      lineageCurrentNodeId: lineageCurrentFor(memoryId, lineage, eligibleEdgeIds),
      clusterIds: clusters.map((cluster) => cluster.clusterId).slice(0, 3),
      contradictions: snapshot.contradictions.conflictEdges
        .filter((edge) => defaultGraphExpansionEligible(edge)).length,
      governance: GOVERNANCE_NOTICE,
    };
  }
}

/**
 * Recomputes the "current evidence-backed node" from the seed using ONLY
 * default-expansion-eligible edges (linked via the content-addressed edge id
 * carried by each lineage transition). An ineligible (low-confidence AI)
 * supersession edge can never make the delivered Lineage line name a node:
 * when the only supersession evidence is ineligible, no lineage is claimed.
 * When the service's own conclusion was that the seed is its own current node
 * (no supersession at all), that established line is preserved unchanged.
 */
function lineageCurrentFor(
  memoryId: string,
  lineage: { rootMemoryId: string | null; currentNodeId: string | null; transitions?: Array<{ fromId: string; toId: string | null; transition: string; edgeId: string }> } | undefined,
  eligibleEdgeIds: Set<string>,
): string | null {
  if (lineage === undefined) return null;
  if (lineage.rootMemoryId !== memoryId) return lineage.currentNodeId ?? null;
  const supersessions = (lineage.transitions ?? [])
    .filter((transition) =>
      transition.transition === 'supersession' &&
      transition.fromId === memoryId &&
      transition.toId !== null &&
      eligibleEdgeIds.has(transition.edgeId));
  if (supersessions.length > 0) return supersessions[supersessions.length - 1].toId as string;
  return lineage.currentNodeId === memoryId ? memoryId : null;
}
