import { Color } from 'three';
import type { MemoryType } from '@/features/memory/model/types';
import type { ThemeName } from '@/app/theme';

/**
 * Scene palette, resolved PER THEME from one semantic source. Both themes
 * describe the same product: luminous memory orbs, quiet edges, restrained
 * atmosphere. Node materials render with tone mapping disabled, so these hex
 * values appear on screen essentially as authored.
 */
export interface VizPalette {
  /** Canvas backdrop + matching haze. */
  background: Color;
  fog: Color;
  fogNear: number;
  fogFar: number;
  /** Selected node + emphasized connections. */
  accent: Color;
  /** Directly related nodes / hover-linked edges. */
  accentConnected: Color;
  /** Idle connection lines — visible but subordinate. */
  lineIdle: Color;
  lineIdleOpacity: number;
  /** De-emphasized connections while a selection is active. */
  lineDimmed: Color;
  lineDimmedOpacity: number;
  /** Accent overlay on emphasized edges. */
  lineAccentOpacity: number;
  /** Ambient neural dust. */
  ambient: Color;
  ambientOpacity: number;
  /** Dimmed nodes melt toward this tone but KEEP part of their identity. */
  dimTone: Color;
  /** How much of the type tint a dimmed node retains (0..1). */
  dimKeep: number;
  /** Uniform emissive lift so shaded hemispheres never fall to black. */
  nodeEmissive: Color;
  nodeEmissiveIntensity: number;
  /** Lighting rig. */
  hemiSky: Color;
  hemiGround: Color;
  hemiIntensity: number;
  keyColor: Color;
  keyIntensity: number;
  rimColor: Color;
  rimIntensity: number;
  /** Per-type node tints. */
  tints: Record<MemoryType, Color>;
}

const DARK_TINTS: Record<MemoryType, string> = {
  decision: '#aaa8a6',
  research: '#979699',
  technical: '#96969e',
  learning: '#88888c',
  project: '#b0afb2',
  conversation: '#929295',
  testing: '#a2a2a8',
};

const LIGHT_TINTS: Record<MemoryType, string> = {
  decision: '#c05f24',
  research: '#96742a',
  technical: '#1e7f98',
  learning: '#1f8a55',
  project: '#5f4bd8',
  conversation: '#54678e',
  testing: '#b34f6d',
};

function buildPalette(theme: ThemeName): VizPalette {
  if (theme === 'light') {
    return {
      background: new Color('#e7ecf4'),
      fog: new Color('#e7ecf4'),
      fogNear: 17,
      fogFar: 44,
      accent: new Color('#d96a25'),
      accentConnected: new Color('#147554'),
      lineIdle: new Color('#8792ab'),
      lineIdleOpacity: 0.62,
      lineDimmed: new Color('#c3cad8'),
      lineDimmedOpacity: 0.4,
      lineAccentOpacity: 0.95,
      ambient: new Color('#a9b5ca'),
      ambientOpacity: 0.55,
      dimTone: new Color('#d3d9e4'),
      dimKeep: 0.3,
      nodeEmissive: new Color('#ffffff'),
      nodeEmissiveIntensity: 0.03,
      hemiSky: new Color('#ffffff'),
      hemiGround: new Color('#c9d2e0'),
      hemiIntensity: 1.05,
      keyColor: new Color('#ffffff'),
      keyIntensity: 0.85,
      rimColor: new Color('#b9c8ff'),
      rimIntensity: 0.4,
      tints: toColors(LIGHT_TINTS),
    };
  }
  return {
    background: new Color('#08090d'),
    fog: new Color('#08090d'),
    fogNear: 17,
    fogFar: 44,
    accent: new Color('#ff790b'),
    accentConnected: new Color('#82d4a2'),
    lineIdle: new Color('#73737c'),
    lineIdleOpacity: 0.36,
    lineDimmed: new Color('#45454b'),
    lineDimmedOpacity: 0.19,
    lineAccentOpacity: 0.95,
    ambient: new Color('#888890'),
    ambientOpacity: 0.23,
    dimTone: new Color('#38383d'),
    dimKeep: 0.24,
    nodeEmissive: new Color('#ffffff'),
    nodeEmissiveIntensity: 0.025,
    hemiSky: new Color('#e3e2e2'),
    hemiGround: new Color('#303037'),
    hemiIntensity: 0.8,
    keyColor: new Color('#fff3e4'),
    keyIntensity: 1.25,
    rimColor: new Color('#d9d8dc'),
    rimIntensity: 0.55,
    tints: toColors(DARK_TINTS),
  };
}

function toColors(record: Record<MemoryType, string>): Record<MemoryType, Color> {
  return Object.fromEntries(
    Object.entries(record).map(([type, hex]) => [type, new Color(hex)]),
  ) as Record<MemoryType, Color>;
}

const paletteCache = new Map<ThemeName, VizPalette>();

/** Cached per-theme palette — stable object identity per theme. */
export function getVizPalette(theme: ThemeName): VizPalette {
  let palette = paletteCache.get(theme);
  if (!palette) {
    palette = buildPalette(theme);
    paletteCache.set(theme, palette);
  }
  return palette;
}

/** Hex tints for DOM surfaces (legend dots) — mirrors the 3D tints. */
export const TYPE_TINT_HEX: Record<ThemeName, Record<MemoryType, string>> = {
  dark: DARK_TINTS,
  light: LIGHT_TINTS,
};

/**
 * Scene motion vocabulary. Every animated value in the brain lives here so
 * the "how alive is it" dial is tuned in one place. All values are deliberately
 * small — the brain should feel like it is breathing, not performing.
 */
export const VIZ_MOTION = {
  /** Pointer parallax: max rig tilt (radians) and easing (per-second decay). */
  parallaxTiltY: 0.055,
  parallaxTiltX: 0.04,
  parallaxSmoothing: 0.004,
  /** Ambient dust: yaw drift (rad/s) and breathing scale/period. */
  ambientDrift: 0.016,
  ambientBreathe: 0.009,
  ambientBreathePeriod: 0.35,
  /** Whole-group idle breathe for memory nodes. */
  nodeBreathe: 0.006,
  nodeBreathePeriod: 0.28,
  /** Shared easing constants for material/scale lerps (per-second decay). */
  nodeLerp: 0.0015,
  opacityLerp: 0.002,
  /** Selection ring: gentle scale pulse (amplitude + period, seconds). */
  ringPulseAmplitude: 0.035,
  ringPulsePeriod: 0.9,
  /** Initial reveal: duration (seconds) and start scale of the brain group. */
  revealDuration: 0.9,
  revealFromScale: 0.93,
  /** Selection burst: travel speed plus stagger, faster than ambient drift. */
  burstSpeed: 1.1,
  burstSpeedJitter: 0.35,
  burstStagger: 0.12,
  /** Ambient pulse drift between bursts. */
  ambientPulseSpeed: 0.22,
  ambientPulseSpeedRange: 0.22,
  pulseRestMin: 0.6,
  pulseRestRange: 1.8,
  /** Camera transitions (Reset/Fit/Focus): exponential smoothing decay. */
  cameraLerp: 0.002,
  /** Theme blending in the canvas (background/fog/lights), per-second decay. */
  themeLerp: 0.004,
} as const;

/**
 * Ambient dust field density. The silhouette SHAPE lives in
 * `features/memory/graph/brainShape.ts` — the single source of truth shared
 * with the node layout and camera fitting, so dust and memories agree.
 */
export const VIZ_AMBIENT = {
  count: 2200,
  countCompact: 900,
  size: 0.05,
  sizeCompact: 0.06,
} as const;
