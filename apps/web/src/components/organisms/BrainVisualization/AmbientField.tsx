import { useEffect, useMemo, useRef } from 'react';
import { useFrame } from '@react-three/fiber';
import type { Group, Points, PointsMaterial } from 'three';
import { BufferAttribute, BufferGeometry, CanvasTexture } from 'three';
import { BRAIN } from '@/features/memory/graph/brainShape';
import { VIZ_AMBIENT, VIZ_MOTION, type VizPalette } from './vizTheme';

/** Soft round sprite so dust particles are glows, not squares. */
function createDustTexture(): CanvasTexture {
  const canvas = document.createElement('canvas');
  canvas.width = 64;
  canvas.height = 64;
  const context = canvas.getContext('2d')!;
  const gradient = context.createRadialGradient(32, 32, 0, 32, 32, 32);
  gradient.addColorStop(0, 'rgba(255,255,255,1)');
  gradient.addColorStop(0.4, 'rgba(255,255,255,0.6)');
  gradient.addColorStop(1, 'rgba(255,255,255,0)');
  context.fillStyle = gradient;
  context.fillRect(0, 0, 64, 64);
  const texture = new CanvasTexture(canvas);
  texture.needsUpdate = true;
  return texture;
}

/** Deterministic RNG so the neural dust field is stable across reloads. */
function mulberry32(seed: number): () => number {
  let a = seed;
  return () => {
    a |= 0;
    a = (a + 0x6d2b79f5) | 0;
    let t = Math.imul(a ^ (a >>> 15), 1 | a);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

/**
 * Particle volume forming the two-hemisphere brain silhouette. The shape is
 * sampled from the SHARED `BRAIN` definition — the same constants that shape
 * the memory-node layout and camera fitting — so dust and memories always
 * describe one coherent organ. Dust stays dimmer than the nodes: it is
 * atmosphere, never competition. Color/opacity blend toward the theme palette.
 */
export function AmbientField({
  palette,
  compact,
  reducedMotion,
}: {
  palette: VizPalette;
  compact: boolean;
  reducedMotion: boolean;
}) {
  const groupRef = useRef<Group>(null);
  const pointsRef = useRef<Points>(null);

  const dustTexture = useMemo(() => createDustTexture(), []);
  useEffect(() => () => dustTexture.dispose(), [dustTexture]);

  const positions = useMemo(() => {
    const count = compact ? VIZ_AMBIENT.countCompact : VIZ_AMBIENT.count;
    const random = mulberry32(20260823);
    const [rx, ry, rz] = BRAIN.radii;
    const midlineGap = BRAIN.midlineGap;

    const array = new Float32Array(count * 3);
    let written = 0;
    while (written < count) {
      // Gaussian-ish sampling inside the unit ball, then shaped.
      const x = random() * 2 - 1;
      const y = random() * 2 - 1;
      const z = random() * 2 - 1;
      const d = x * x + y * y + z * z;
      if (d > 1 || d < 0.02) continue;

      let px = x * rx;
      // Flatter underside, cortex-like (same flattening as the node layout).
      const py = y * ry * (y < 0 ? BRAIN.flattenBottom : 1);
      const pz = z * rz;
      // Split into two hemispheres: push points away from the midline.
      if (Math.abs(px) < midlineGap) px += Math.sign(px || random() - 0.5) * midlineGap;

      array[written * 3] = px;
      array[written * 3 + 1] = py;
      array[written * 3 + 2] = pz;
      written += 1;
    }
    return array;
  }, [compact]);

  const geometry = useMemo<BufferGeometry>(() => {
    const geo = new BufferGeometry();
    geo.setAttribute('position', new BufferAttribute(positions, 3));
    return geo;
  }, [positions]);

  useFrame(({ clock }, delta) => {
    const group = groupRef.current;
    if (!group) return;

    // Blend dust color/opacity toward the theme palette (smooth theme swap).
    const points = pointsRef.current;
    const material = points?.material as PointsMaterial | undefined;
    if (material) {
      const k = 1 - Math.pow(VIZ_MOTION.themeLerp, delta);
      material.color.lerp(palette.ambient, k);
      material.opacity += (palette.ambientOpacity - material.opacity) * k;
    }

    if (!reducedMotion) {
      group.rotation.y += delta * VIZ_MOTION.ambientDrift;
      const breathe =
        1 + Math.sin(clock.elapsedTime * VIZ_MOTION.ambientBreathePeriod) *
          VIZ_MOTION.ambientBreathe;
      group.scale.setScalar(breathe);
    }
  });

  return (
    <group ref={groupRef}>
      <points ref={pointsRef} geometry={geometry} frustumCulled={false}>
        <pointsMaterial
          map={dustTexture}
          alphaMap={dustTexture}
          transparent
          size={compact ? VIZ_AMBIENT.sizeCompact : VIZ_AMBIENT.size}
          sizeAttenuation
          color={palette.ambient}
          opacity={palette.ambientOpacity}
          depthWrite={false}
        />
      </points>
    </group>
  );
}
