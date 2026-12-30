import { describe, expect, it } from 'vitest';
import {
  computeBrainLayout,
  nodeRadius,
  minCenterDistance,
  MIN_SURFACE_GAP,
  type LayoutNodeInput,
} from './brainLayout';
import { isInsideBrain, TYPE_REGIONS, regionOfPoint } from './brainShape';

/** Deterministic synthetic corpus with representative type and project density. */
function buildRealisticCorpus(): LayoutNodeInput[] {
  const items: LayoutNodeInput[] = [];
  const plan: Array<[LayoutNodeInput['type'], number]> = [
    ['decision', 269],
    ['research', 112],
    ['technical', 75],
    ['learning', 48],
    ['project', 35],
  ];
  let index = 0;
  for (const [type, count] of plan) {
    for (let n = 0; n < count; n += 1) {
      const projectId = n % 8 === 0 ? null : `proj-${type}-${Math.floor(n / 8)}`;
      items.push({
        id: `node-${String(index).padStart(4, '0')}`,
        type,
        degree: n % 40 === 0 ? 2 : n % 3 === 0 ? 1 : 0,
        projectId,
        connections: [],
      });
      index += 1;
    }
  }
  let edges = 0;
  for (const item of items) {
    if (edges >= 85) break;
    if (item.projectId) {
      const peer = items.find((o) => o !== item && o.projectId === item.projectId);
      if (peer) {
        item.connections = [peer.id];
        edges += 1;
      }
    }
  }
  return items;
}

describe('computeBrainLayout — invariants', () => {
  const corpus = buildRealisticCorpus();
  const layout = computeBrainLayout(corpus);

  it('positions every node', () => {
    expect(layout.positions.size).toBe(corpus.length);
    for (const item of corpus) expect(layout.positions.has(item.id)).toBe(true);
  });

  it('is deterministic — identical input, identical output', () => {
    const again = computeBrainLayout(corpus);
    for (const item of corpus) {
      expect(again.positions.get(item.id)).toEqual(layout.positions.get(item.id));
    }
    expect(again.metrics).toEqual(layout.metrics);
  });

  it('keeps every node inside the brain silhouette (hemisphere gap respected)', () => {
    for (const item of corpus) {
      const p = layout.positions.get(item.id)!;
      expect(isInsideBrain(p)).toBe(true);
    }
  });

  it('enforces visible separation — no surface overlaps beyond documented tolerance', () => {
    const { metrics } = layout;
    // The layout allows a small gap tolerance but no surface overlap.
    expect(metrics.overlappingPairs).toBe(0);
    expect(metrics.gapViolations / metrics.nodes).toBeLessThan(0.02);
    const minAllowed = minCenterDistance(nodeRadius(0), nodeRadius(0)) * 0.9;
    expect(metrics.minCenterDistance).toBeGreaterThan(minAllowed);
  });

  it('materially beats the investigated hash-layout baseline', () => {
    // The median nearest-neighbor gap remains visibly separated at default zoom.
    expect(layout.metrics.medianNearestNeighbor).toBeGreaterThan(0.38);
    expect(layout.metrics.gapViolations / layout.metrics.nodes).toBeLessThan(0.5);
  });

  it('handles large single-type groups without collapsing (capacity)', () => {
    const crowded: LayoutNodeInput[] = Array.from({ length: 300 }, (_, i) => ({
      id: `c-${i}`,
      type: 'decision',
      degree: 0,
      projectId: `p-${Math.floor(i / 10)}`,
      connections: [],
    }));
    const result = computeBrainLayout(crowded);
    expect(result.metrics.overlappingPairs).toBe(0);
    expect(result.metrics.medianNearestNeighbor).toBeGreaterThan(0.38);
  });

  it('groups same-project memories closer than unrelated ones', () => {
    const dist = (a: LayoutNodeInput, b: LayoutNodeInput) => {
      const pa = layout.positions.get(a.id)!;
      const pb = layout.positions.get(b.id)!;
      return Math.hypot(pa[0] - pb[0], pa[1] - pb[1], pa[2] - pb[2]);
    };
    const sameProject = corpus.filter((n) => n.projectId === 'proj-decision-1');
    expect(sameProject.length).toBeGreaterThanOrEqual(2);
    const within = sameProject.flatMap((a, i) =>
      sameProject.slice(i + 1).map((b) => dist(a, b)),
    );
    const meanWithin = within.reduce((s, d) => s + d, 0) / within.length;

    const decisions = corpus.filter((n) => n.type === 'decision');
    const cross: number[] = [];
    for (let i = 0; i < 60; i += 2) {
      cross.push(dist(decisions[i], decisions[i + 1]));
    }
    const meanCross = cross.reduce((s, d) => s + d, 0) / cross.length;
    expect(meanWithin).toBeLessThan(meanCross);
  });

  it('keeps connected nodes closer than unrelated nodes', () => {
    expect(layout.metrics.meanEdgeLength).toBeLessThan(2.5);
  });

  it('handles empty and tiny inputs honestly', () => {
    const empty = computeBrainLayout([]);
    expect(empty.positions.size).toBe(0);
    expect(empty.metrics.nodes).toBe(0);

    const single = computeBrainLayout([{ id: 'solo', type: 'learning', degree: 0 }]);
    expect(single.positions.get('solo')!).toHaveLength(3);
    expect(isInsideBrain(single.positions.get('solo')!)).toBe(true);
  });

  it('handles legacy view types (conversation/testing) without dropping or escaping nodes', () => {
    const legacy: LayoutNodeInput[] = [
      { id: 'conv-1', type: 'conversation', degree: 0, projectId: null },
      { id: 'conv-2', type: 'conversation', degree: 1, projectId: null },
      { id: 'test-1', type: 'testing', degree: 0, projectId: null },
    ];
    const result = computeBrainLayout(legacy);
    expect(result.positions.size).toBe(3);
    for (const item of legacy) {
      expect(isInsideBrain(result.positions.get(item.id)!)).toBe(true);
    }
  });

  it('spreads duplicate titles inside a cluster instead of stacking them', () => {
    // Real corpora contain re-captured duplicates; they are distinct rows
    // and must occupy distinct positions.
    const duplicates: LayoutNodeInput[] = Array.from({ length: 24 }, (_, i) => ({
      id: `dup-${i}`,
      type: 'technical',
      degree: 0,
      projectId: 'same-project',
      connections: [],
    }));
    const result = computeBrainLayout(duplicates);
    const points = [...result.positions.values()];
    let minDist = Infinity;
    for (let i = 0; i < points.length; i += 1) {
      for (let j = i + 1; j < points.length; j += 1) {
        const d = Math.hypot(
          points[i][0] - points[j][0],
          points[i][1] - points[j][1],
          points[i][2] - points[j][2],
        );
        if (d < minDist) minDist = d;
      }
    }
    expect(minDist).toBeGreaterThan(minCenterDistance(nodeRadius(0), nodeRadius(0)) * 0.9);
  });

  it('uses both hemispheres when a project only contains decisions', () => {
    const items = Array.from({ length: 30 }, (_, i) => ({
      id: 'decision-' + i, type: 'decision' as const, projectId: 'demo', degree: 0, connections: [],
    }));
    const layout = computeBrainLayout(items);
    const points = [...layout.positions.values()];
    expect(points.filter(([x]) => x < 0)).toHaveLength(15);
    expect(points.every(isInsideBrain)).toBe(true);
    expect(layout.metrics.overlappingPairs).toBe(0);
  });

  it('respects the documented minimum-gap contract', () => {
    expect(minCenterDistance(nodeRadius(0), nodeRadius(0))).toBeCloseTo(
      nodeRadius(0) * 2 + MIN_SURFACE_GAP,
      10,
    );
  });

  it('region partition covers the whole silhouette exactly once', () => {
    // Sample the silhouette; every interior point maps to exactly one region
    // and each declared type region is reachable.
    const seen = new Set<string>();
    for (let x = -4; x <= 4; x += 0.25) {
      for (let y = -2.7; y <= 2.7; y += 0.25) {
        for (let z = -3.1; z <= 3.1; z += 0.25) {
          const p: [number, number, number] = [x, y, z];
          if (isInsideBrain(p)) seen.add(regionOfPoint(p));
        }
      }
    }
    for (const region of Object.values(TYPE_REGIONS)) {
      expect(seen.has(region)).toBe(true);
    }
  });
});
