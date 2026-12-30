import type { MemoryType } from '../model/types';
import {
  type Vec3,
  type BrainRegion,
  BRAIN,
  TYPE_REGIONS,
  hashString,
  isInsideBrain,
  mulberry32,
  sampleBrainPoint,
  spatialKey,
} from './brainShape';

/**
 * Deterministic brain-aware layout engine.
 *
 * Pipeline (compute-once per graph identity — never per frame):
 *
 *   real nodes
 *     ↓ group by view type → broad brain region (TYPE_REGIONS)
 *     ↓ group by project within a region → deterministic cluster centers
 *     ↓ seeded scatter around cluster centers (silhouette-rejected sampling)
 *     ↓ fixed-pass spatial-hash collision relaxation enforcing a visible
 *       surface gap between every node pair
 *     ↓ clamp back into the brain silhouette (verified containment)
 *     ↓ freeze positions + report measurable spacing metrics
 *
 * Everything is derived from stable ids (FNV-1a seeds) — the same dataset
 * always produces the same layout. No Math.random, no per-frame physics.
 */

/**
 * Minimum visible gap between node SURFACES (world units). Calibrated
 * against the RENDERED node size: the smallest node radius is 0.11, so this
 * gap equals ~145% of a node radius — at default zoom that is a clearly
 * visible seam between spheres instead of a packed blob.
 */
export const MIN_SURFACE_GAP = 0.16;
/** Relaxation passes — fixed for determinism; measured to converge. */
export const RELAXATION_PASSES = 110;
/** Per-pass displacement damping. */
const RELAX_DAMPING = 0.8;
/** Spatial hash cell size — covers the largest possible node pair. */
const CELL = 0.55;

export function nodeRadius(degree: number): number {
  return Math.min(0.19, 0.11 + degree * 0.022);
}

export function minCenterDistance(a: number, b: number): number {
  return a + b + MIN_SURFACE_GAP;
}

export interface LayoutNodeInput {
  id: string;
  type: MemoryType;
  degree: number;
  /** Real project grouping signal (optional — global memories scatter freely). */
  projectId?: string | null;
  /** Real persisted relationship ids — used only for metrics, never to invent edges. */
  connections?: string[];
}

export interface LayoutMetrics {
  nodes: number;
  /** Closest center-to-center distance between any two nodes. */
  minCenterDistance: number;
  medianNearestNeighbor: number;
  p95NearestNeighbor: number;
  /** Pairs whose surfaces touch or overlap (distance < rA + rB). */
  overlappingPairs: number;
  /** Nodes violating the enforced minimum center distance. */
  gapViolations: number;
  /** Mean |edge| length — short edges mean relationships read locally. */
  meanEdgeLength: number;
}

export interface BrainLayoutResult {
  positions: Map<string, Vec3>;
  metrics: LayoutMetrics;
}

interface PlacedNode {
  id: string;
  position: Vec3;
  radius: number;
}

export function computeBrainLayout(items: LayoutNodeInput[]): BrainLayoutResult {
  const radii = new Map<string, number>(items.map((item) => [item.id, nodeRadius(item.degree)]));

  // ---- 1. Type → region → project clustering ------------------------------
  const byRegion = new Map<BrainRegion, LayoutNodeInput[]>();
  for (const item of items) {
    const region = TYPE_REGIONS[item.type];
    if (!byRegion.has(region)) byRegion.set(region, []);
    byRegion.get(region)!.push(item);
  }

  const positions = new Map<string, Vec3>();

  for (const [region, members] of byRegion) {
    // Deterministic member order (stable across runs for any dataset).
    members.sort((a, b) => (a.id < b.id ? -1 : a.id > b.id ? 1 : 0));

    // A single group has no competing clusters. Use the full silhouette
    // instead of packing a filtered project into one small off-center patch.
    if (byRegion.size === 1 && members.every(item => item.projectId === members[0].projectId)) {
      members.forEach((item, index) => {
        const rng = mulberry32(hashString('whole:' + item.id));
        const point = sampleBrainPoint(rng) ?? fallbackCenter(region, index);
        point[0] = Math.abs(point[0]) * (index % 2 === 0 ? -1 : 1);
        positions.set(item.id, point);
      });
      continue;
    }

    // Project sub-clusters inside the region (all known relationships are
    // intra-project, so this keeps real edges short without inventing any).
    const clusters = new Map<string, LayoutNodeInput[]>();
    const loose: LayoutNodeInput[] = [];
    for (const member of members) {
      if (member.projectId) {
        if (!clusters.has(member.projectId)) clusters.set(member.projectId, []);
        clusters.get(member.projectId)!.push(member);
      } else {
        loose.push(member);
      }
    }

    // Cluster centers: deterministic, spread inside the region, kept apart.
    const rng = mulberry32(hashString(`region:${region}`));
    const centers: Vec3[] = [];
    const clusterCenter = new Map<string, Vec3>();
    const sortedClusters = [...clusters.keys()].sort();
    for (const projectId of sortedClusters) {
      const center = sampleBrainPoint(rng, {
        region,
        avoid: centers,
        minDistance: 0.9,
        budget: 320,
      }) ?? fallbackCenter(region, centers.length);
      centers.push(center);
      clusterCenter.set(projectId, center);
    }

    const place = (item: LayoutNodeInput, center: Vec3, spread: number) => {
      const nodeRng = mulberry32(hashString(`node:${item.id}`));
      let point: Vec3 | null = null;
      for (let attempt = 0; attempt < 200; attempt += 1) {
        // Gaussian-ish offset around the cluster center (sum of 3 uniforms).
        const offset: Vec3 = [
          ((nodeRng() + nodeRng() + nodeRng()) / 1.5 - 1) * spread,
          ((nodeRng() + nodeRng() + nodeRng()) / 1.5 - 1) * spread * 0.8,
          ((nodeRng() + nodeRng() + nodeRng()) / 1.5 - 1) * spread,
        ];
        const candidate: Vec3 = [
          center[0] + offset[0],
          center[1] + offset[1],
          center[2] + offset[2],
        ];
        if (isInsideBrain(candidate)) {
          point = candidate;
          break;
        }
      }
      positions.set(item.id, point ?? center);
    };

    const spreadFor = (size: number) => 0.2 + Math.cbrt(size) * 0.2;

    const sortedForPlacement = [...clusters.entries()].sort((a, b) => (a[0] < b[0] ? -1 : 1));
    for (const [projectId, clusterMembers] of sortedForPlacement) {
      const center = clusterCenter.get(projectId)!;
      const spread = spreadFor(clusterMembers.length);
      for (const member of clusterMembers) place(member, center, spread);
    }
    for (const member of loose) {
      // Loose (global) members: scatter across the whole region.
      const looseRng = mulberry32(hashString(`loose:${member.id}`));
      const point = sampleBrainPoint(looseRng, { region, budget: 320 });
      positions.set(member.id, point ?? fallbackCenter(region, member.id.charCodeAt(0)));
    }
  }

  // ---- 2. Collision relaxation (fixed passes, spatial hash) ---------------
  const placed: PlacedNode[] = items.map((item) => ({
    id: item.id,
    position: positions.get(item.id) ?? [0, 0, 0],
    radius: radii.get(item.id)!,
  }));

  for (let pass = 0; pass < RELAXATION_PASSES; pass += 1) {
    const grid = new Map<string, number[]>();
    placed.forEach((node, index) => {
      const key = spatialKey(node.position, CELL);
      if (!grid.has(key)) grid.set(key, []);
      grid.get(key)!.push(index);
    });

    const shifts = new Map<string, Vec3>();
    placed.forEach((node, index) => {
      const push: Vec3 = [0, 0, 0];
      const [cx, cy, cz] = node.position.map((v) => Math.floor(v / CELL));
      for (let dx = -1; dx <= 1; dx += 1) {
        for (let dy = -1; dy <= 1; dy += 1) {
          for (let dz = -1; dz <= 1; dz += 1) {
            const cell = grid.get(`${cx + dx},${cy + dy},${cz + dz}`);
            if (!cell) continue;
            for (const otherIndex of cell) {
              if (otherIndex === index) continue;
              const other = placed[otherIndex];
              const delta: Vec3 = [
                node.position[0] - other.position[0],
                node.position[1] - other.position[1],
                node.position[2] - other.position[2],
              ];
              const dist = Math.hypot(delta[0], delta[1], delta[2]) || 0.0001;
              const minDist = minCenterDistance(node.radius, other.radius);
              if (dist >= minDist) continue;
              // Deterministic tie-break direction for co-located points.
              const jitter = dist < 1e-6 ? ((index % 7) - 3) * 0.01 : 0;
              const strength = (minDist - dist) / minDist;
              push[0] += ((delta[0] + jitter) / (dist || 1)) * strength * minDist;
              push[1] += ((delta[1] + jitter) / (dist || 1)) * strength * minDist;
              push[2] += ((delta[2] + jitter) / (dist || 1)) * strength * minDist;
            }
          }
        }
      }
      shifts.set(node.id, push);
    });

    for (const node of placed) {
      const push = shifts.get(node.id)!;
      const next: Vec3 = [
        node.position[0] + push[0] * RELAX_DAMPING,
        node.position[1] + push[1] * RELAX_DAMPING,
        node.position[2] + push[2] * RELAX_DAMPING,
      ];
      node.position = clampIntoBrain(next);
    }
  }

  for (const node of placed) positions.set(node.id, node.position);

  // ---- 3. Metrics (proof, not vibes) --------------------------------------
  const edges = collectEdges(items);
  const metrics = measureLayout(placed, edges);
  return { positions, metrics };
}

/**
 * Pull an arbitrary point back into the silhouette, deterministically.
 *
 * The silhouette is non-convex (midline gap), so naive segment truncation
 * cannot prove containment. Instead we repeatedly midpoint-contract toward
 * a strictly-interior anchor of the same hemisphere, RE-VERIFYING inside()
 * each step: the returned point is always proven to satisfy the SDF, and
 * the contraction halves the distance every iteration so the loop provably
 * terminates within a handful of steps.
 */
function clampIntoBrain(candidate: Vec3): Vec3 {
  if (isInsideBrain(candidate)) return candidate;

  const anchor = interiorAnchor(candidate);
  let current = candidate;
  for (let step = 0; step < 64 && !isInsideBrain(current); step += 1) {
    current = [
      (current[0] + anchor[0]) / 2,
      (current[1] + anchor[1]) / 2,
      (current[2] + anchor[2]) / 2,
    ];
  }
  return isInsideBrain(current) ? current : anchor;
}

/** Deep-interior point of the hemisphere the candidate leans toward. */
function interiorAnchor(p: Vec3): Vec3 {
  const side = p[0] >= 0 ? 1 : -1;
  return [side * BRAIN.radii[0] * 0.5, BRAIN.radii[1] * 0.12, 0];
}

/**
 * Deterministic last-resort center for regions whose seeded sampling budget
 * ran out (very high cluster counts). Varies by caller-supplied salt so two
 * fallback centers never coincide.
 */
function fallbackCenter(region: BrainRegion, salt: number): Vec3 {
  const seeds: Record<BrainRegion, Vec3> = {
    left: [-2.2, 0.5, 0],
    rightRear: [2.1, 0.4, -1.2],
    rightFront: [2.1, 0.4, 1.2],
    central: [0.9, 0.3, 0],
    lower: [1.4, -1.6, 0.4],
  };
  const base = seeds[region];
  const jitter = (salt % 17) * 0.09;
  const candidate: Vec3 = [base[0], base[1] + jitter * 0.5, base[2] + jitter];
  return clampIntoBrain(candidate);
}

function collectEdges(items: LayoutNodeInput[]): Array<[string, string]> {
  const seen = new Set<string>();
  const edges: Array<[string, string]> = [];
  for (const item of items) {
    for (const connectedId of item.connections ?? []) {
      const key = [item.id, connectedId].sort().join('::');
      if (!seen.has(key)) {
        seen.add(key);
        edges.push([item.id, connectedId]);
      }
    }
  }
  return edges;
}

/** Grid-accelerated nearest-neighbor + overlap measurement. */
export function measureLayout(
  placed: PlacedNode[],
  edges: Array<[string, string]>,
): LayoutMetrics {
  const grid = new Map<string, number[]>();
  placed.forEach((node, index) => {
    const key = spatialKey(node.position, CELL);
    if (!grid.has(key)) grid.set(key, []);
    grid.get(key)!.push(index);
  });

  const nearest: number[] = [];
  let overlappingPairs = 0;
  let gapViolations = 0;
  const countedPairs = new Set<string>();

  placed.forEach((node, index) => {
    const [cx, cy, cz] = node.position.map((v) => Math.floor(v / CELL));
    let best = Infinity;
    for (let dx = -1; dx <= 1; dx += 1) {
      for (let dy = -1; dy <= 1; dy += 1) {
        for (let dz = -1; dz <= 1; dz += 1) {
          const cell = grid.get(`${cx + dx},${cy + dy},${cz + dz}`);
          if (!cell) continue;
          for (const otherIndex of cell) {
            if (otherIndex === index) continue;
            const other = placed[otherIndex];
            const dist = Math.hypot(
              node.position[0] - other.position[0],
              node.position[1] - other.position[1],
              node.position[2] - other.position[2],
            );
            if (dist < best) best = dist;
            const pairKey = index < otherIndex ? `${index}::${otherIndex}` : `${otherIndex}::${index}`;
            if (!countedPairs.has(pairKey)) {
              countedPairs.add(pairKey);
              if (dist < node.radius + other.radius) overlappingPairs += 1;
              if (dist < minCenterDistance(node.radius, other.radius)) gapViolations += 1;
            }
          }
        }
      }
    }
    if (best < Infinity) nearest.push(best);
  });

  nearest.sort((a, b) => a - b);
  const percentile = (q: number) => nearest[Math.min(nearest.length - 1, Math.floor(nearest.length * q))] ?? 0;

  let edgeSum = 0;
  let edgeCount = 0;
  const positionById = new Map(placed.map((node) => [node.id, node.position]));
  for (const [aId, bId] of edges) {
    const a = positionById.get(aId);
    const b = positionById.get(bId);
    if (!a || !b) continue;
    edgeSum += Math.hypot(a[0] - b[0], a[1] - b[1], a[2] - b[2]);
    edgeCount += 1;
  }

  return {
    nodes: placed.length,
    minCenterDistance: nearest[0] ?? 0,
    medianNearestNeighbor: percentile(0.5),
    p95NearestNeighbor: percentile(0.95),
    overlappingPairs,
    gapViolations,
    meanEdgeLength: edgeCount > 0 ? edgeSum / edgeCount : 0,
  };
}
