import type { MemoryType } from '../model/types';

/** Shared visualization silhouette and coordinate system for the memory brain. */

export const BRAIN = {
  /** Semi-axes of the cerebral mass: x (hemispheres), y (height), z (depth). */
  radii: [4.15, 2.85, 3.2] as const,
  /** Half-width of the midline groove separating the hemispheres. */
  midlineGap: 0.42,
  /** Underside flattening: negative y is divided by this (cortex-like base). */
  flattenBottom: 0.8,
} as const;

export type Vec3 = [number, number, number];

/**
 * True when a point lies inside the cerebral silhouette (hemisphere gap
 * excluded). Pure; used by layout sampling, relaxation clamping, dust
 * shaping, and tests.
 */
export function isInsideBrain(p: Vec3): boolean {
  if (Math.abs(p[0]) < BRAIN.midlineGap) return false;
  const y = p[1] < 0 ? p[1] / BRAIN.flattenBottom : p[1];
  const nx = p[0] / BRAIN.radii[0];
  const ny = y / BRAIN.radii[1];
  const nz = p[2] / BRAIN.radii[2];
  return nx * nx + ny * ny + nz * nz <= 1;
}

/**
 * Visualization regions for semantic memory types.
 * These zones are layout heuristics, not claims about neuroscience.
 */
export const TYPE_REGIONS: Record<MemoryType, BrainRegion> = {
  decision: 'left',
  research: 'rightRear',
  technical: 'rightFront',
  learning: 'lower',
  project: 'central',
  conversation: 'central',
  testing: 'rightFront',
};

export type BrainRegion = 'left' | 'rightRear' | 'rightFront' | 'central' | 'lower';

/**
 * Region test for a point INSIDE the brain. Evaluation order matters — the
 * zones form a partition: lower band first, then the central corridor, then
 * the hemispheres split front/rear on the right.
 */
export function regionOfPoint(p: Vec3): BrainRegion {
  if (p[1] < -0.95) return 'lower';
  if (Math.abs(p[0]) < 1.35) return 'central';
  if (p[0] < 0) return 'left';
  return p[2] < 0 ? 'rightRear' : 'rightFront';
}

/**
 * Deterministic PRNG (mulberry32) so every layout decision is reproducible
 * from integer seeds derived from stable ids.
 */
export function mulberry32(seed: number): () => number {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) | 0;
    let t = Math.imul(a ^ (a >>> 15), 1 | a);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

/** FNV-1a string hash used for deterministic layout. */
export function hashString(value: string): number {
  let hash = 2166136261;
  for (let index = 0; index < value.length; index += 1) {
    hash ^= value.charCodeAt(index);
    hash = Math.imul(hash, 16777619);
  }
  return hash >>> 0;
}

/**
 * Rejection-sample a point inside the brain (optionally restricted to a
 * region and a minimum distance from existing accepted points). Deterministic
 * given the seeded rng. Returns null if the budget is exhausted — callers
 * must fall back (e.g. accept the last interior point).
 */
export function sampleBrainPoint(
  rng: () => number,
  options: { region?: BrainRegion; avoid?: Vec3[]; minDistance?: number; budget?: number } = {},
): Vec3 | null {
  const budget = options.budget ?? 240;
  const minDistance = options.minDistance ?? 0;
  const avoid = options.avoid ?? [];
  for (let attempt = 0; attempt < budget; attempt += 1) {
    const candidate: Vec3 = [
      (rng() * 2 - 1) * BRAIN.radii[0],
      (rng() * 2 - 1) * BRAIN.radii[1],
      (rng() * 2 - 1) * BRAIN.radii[2],
    ];
    if (!isInsideBrain(candidate)) continue;
    if (options.region && regionOfPoint(candidate) !== options.region) continue;
    let tooClose = false;
    for (const other of avoid) {
      if (Math.hypot(candidate[0] - other[0], candidate[1] - other[1], candidate[2] - other[2]) < minDistance) {
        tooClose = true;
        break;
      }
    }
    if (!tooClose) return candidate;
  }
  return null;
}

/** Squared-distance key for spatial hashing. */
export function spatialKey(p: Vec3, cell: number): string {
  return `${Math.floor(p[0] / cell)},${Math.floor(p[1] / cell)},${Math.floor(p[2] / cell)}`;
}
