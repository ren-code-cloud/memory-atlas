import type { MemoryGraph } from '@/features/memory/model/graph';
import type { MemoryType } from '@/features/memory/model/types';
import { computeBrainLayout, nodeRadius } from '@/features/memory/graph/brainLayout';

/**
 * Transformation layer: domain MemoryGraph → render-ready scene model.
 * Keeps raw Three.js work decoupled from domain shapes and the page/controller.
 *
 * Spatial placement is delegated to the deterministic brain layout engine
 * (`computeBrainLayout`): view-type brain regions, project sub-clusters, and
 * fixed-pass collision relaxation guarantee visible gaps between nodes. This
 * function is pure and expected to run once per loaded graph identity (the
 * caller memoizes it), never per frame.
 */
export interface VisualizationNode {
  id: string;
  title: string;
  type: MemoryType;
  degree: number;
  radius: number;
  position: [number, number, number];
}

export interface VisualizationEdge {
  id: string;
  sourceIndex: number;
  targetIndex: number;
  origin: 'confirmed' | 'inferred';
}

export interface VisualizationModel {
  nodes: VisualizationNode[];
  edges: VisualizationEdge[];
  /** memory id → ids of directly connected memories */
  adjacency: Map<string, Set<string>>;
}

export function buildVisualizationModel(graph: MemoryGraph): VisualizationModel {
  const indexById = new Map(
    graph.nodes.map((node, index) => [node.memory.id, index] as const),
  );

  const layout = computeBrainLayout(
    graph.nodes.map((node) => ({
      id: node.memory.id,
      type: node.memory.type,
      degree: node.degree,
      projectId: node.memory.projectId ?? null,
      connections: node.memory.connections,
    })),
  );

  if (import.meta.env.DEV && layout.metrics.overlappingPairs > 0) {
    console.warn(
      `[memory] brain layout produced ${layout.metrics.overlappingPairs} overlapping pairs ` +
        `(median NN ${layout.metrics.medianNearestNeighbor.toFixed(3)}u)`,
    );
  }

  const nodes = graph.nodes.map<VisualizationNode>(({ memory, degree }) => ({
    id: memory.id,
    title: memory.title,
    type: memory.type,
    degree,
    radius: nodeRadius(degree),
    position: layout.positions.get(memory.id) ?? [0, 0, 0],
  }));

  const edges = graph.edges.flatMap<VisualizationEdge>((edge) => {
    const sourceIndex = indexById.get(edge.source.memory.id);
    const targetIndex = indexById.get(edge.target.memory.id);
    if (sourceIndex === undefined || targetIndex === undefined) return [];
    return [{ id: edge.id, sourceIndex, targetIndex, origin: edge.origin ?? 'confirmed' }];
  });

  const adjacency = new Map<string, Set<string>>(
    nodes.map((node) => [node.id, new Set<string>()]),
  );
  for (const edge of edges) {
    adjacency.get(nodes[edge.sourceIndex].id)?.add(nodes[edge.targetIndex].id);
    adjacency.get(nodes[edge.targetIndex].id)?.add(nodes[edge.sourceIndex].id);
  }

  return { nodes, edges, adjacency };
}

/**
 * The emphasis set for an active selection: the selected memory plus its
 * direct connections. Everything outside may dim.
 */
export function getSelectionEmphasisIds(
  model: VisualizationModel,
  selectedId: string | null,
): Set<string> | null {
  if (!selectedId) return null;
  const emphasized = new Set<string>([selectedId]);
  const neighbors = model.adjacency.get(selectedId);
  if (neighbors) for (const id of neighbors) emphasized.add(id);
  return emphasized;
}
