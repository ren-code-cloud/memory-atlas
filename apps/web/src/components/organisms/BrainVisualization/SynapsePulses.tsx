import { useEffect, useMemo, useRef } from 'react';
import { useFrame } from '@react-three/fiber';
import type { Mesh } from 'three';
import { SphereGeometry, MeshBasicMaterial } from 'three';
import type { VisualizationModel } from './transform';
import { VIZ_MOTION, type VizPalette } from './vizTheme';

interface Pulse {
  edgeIndex: number;
  /** 0..1 along the edge, in travel direction. */
  progress: number;
  speed: number;
  restUntil: number;
  /** +1 travels source→target, -1 travels target→source. */
  dir: 1 | -1;
}

/**
 * Quiet energy traveling along connections. Ambient pulses drift across the
 * network at all times; selecting a memory fires a short burst that radiates
 * outward from the selected node along its real relationships — the visual
 * signature of the agent retrieving that memory.
 */
export function SynapsePulses({
  model,
  palette,
  emphasisIds,
  selectedId,
  reducedMotion,
  compact,
}: {
  model: VisualizationModel;
  palette: VizPalette;
  emphasisIds: Set<string> | null;
  selectedId: string | null;
  reducedMotion: boolean;
  compact: boolean;
}) {
  const count = compact ? 3 : 5;
  const pulseRefs = useRef<(Mesh | null)[]>([]);
  const clockRef = useRef(0);

  const geometry = useMemo(() => new SphereGeometry(0.034, 10, 10), []);
  const material = useMemo(
    () =>
      new MeshBasicMaterial({
        color: palette.accent.clone(),
        transparent: true,
        opacity: 0.9,
        depthWrite: false,
        toneMapped: false,
        fog: false,
      }),
    [], // material persists across theme changes; color lerps below
  );

  useEffect(() => {
    return () => {
      geometry.dispose();
      material.dispose();
    };
  }, [geometry, material]);

  useFrame((_, delta) => {
    // Keep pulse color in step with the theme palette.
    const k = 1 - Math.pow(VIZ_MOTION.themeLerp, delta);
    material.color.lerp(palette.accent, k);
  });

  const edges = model.edges;

  // Edges eligible for ambient drift.
  const ambientPool = useMemo(() => {
    const all = edges.map((_, index) => index);
    if (emphasisIds === null || selectedId === null) return all;
    const emphasized = all.filter((index) => {
      const edge = edges[index];
      return (
        emphasisIds.has(model.nodes[edge.sourceIndex].id) &&
        emphasisIds.has(model.nodes[edge.targetIndex].id)
      );
    });
    return emphasized.length > 0 ? emphasized : all;
  }, [edges, model, emphasisIds, selectedId]);

  const pulsesRef = useRef<Pulse[] | null>(null);
  // The pulse count depends on the viewport and the graph can shrink between
  // frames, so the array is re-shaped whenever count changes and existing
  // pulses are preserved where possible.
  if (pulsesRef.current === null || pulsesRef.current.length !== count) {
    const previous = pulsesRef.current;
    pulsesRef.current = Array.from({ length: count }, (_, i) =>
      previous?.[i] ?? {
        edgeIndex: i % Math.max(1, edges.length),
        progress: (i / count) * 0.7,
        speed: 0.25 + ((i * 37) % 11) / 60,
        restUntil: 0,
        dir: 1 as const,
      },
    );
  }

  // Selection burst: redirect every pulse onto an emphasized relationship,
  // starting at the selected node and travelling outward toward its neighbor.
  const prevSelectedRef = useRef<string | null>(null);
  useEffect(() => {
    if (selectedId === prevSelectedRef.current) return;
    prevSelectedRef.current = selectedId;

    if (selectedId === null || emphasisIds === null || reducedMotion) return;

    type OutwardEdge = { index: number; dir: 1 | -1 };
    const outward = edges.flatMap<OutwardEdge>((edge, index) => {
      const sourceId = model.nodes[edge.sourceIndex].id;
      const targetId = model.nodes[edge.targetIndex].id;
      if (!emphasisIds.has(sourceId) || !emphasisIds.has(targetId)) return [];
      if (sourceId === selectedId) return [{ index, dir: 1 }];
      if (targetId === selectedId) return [{ index, dir: -1 }];
      return [];
    });
    if (outward.length === 0) return;

    const pulses = pulsesRef.current!;
    for (let i = 0; i < count; i += 1) {
      const pick = outward[i % outward.length];
      pulses[i].edgeIndex = pick.index;
      pulses[i].dir = pick.dir;
      pulses[i].progress = -(i * VIZ_MOTION.burstStagger);
      pulses[i].speed =
        VIZ_MOTION.burstSpeed + Math.random() * VIZ_MOTION.burstSpeedJitter;
      pulses[i].restUntil = 0;
    }
  }, [selectedId, emphasisIds, edges, model, reducedMotion, count]);

  useFrame((_, delta) => {
    if (reducedMotion || edges.length === 0) return;
    clockRef.current += delta;
    const pulses = pulsesRef.current!;

    for (let i = 0; i < count; i += 1) {
      const mesh = pulseRefs.current[i];
      if (!mesh) continue;
      const pulse = pulses[i];
      if (!pulse) continue;

      if (clockRef.current < pulse.restUntil || pulse.progress < 0) {
        mesh.visible = false;
        if (pulse.progress < 0) {
          // Burst departure delay ticks down before the pulse appears.
          pulse.progress += delta * pulse.speed;
          if (pulse.progress >= 0) mesh.visible = true;
        }
        continue;
      }
      mesh.visible = true;

      pulse.progress += delta * pulse.speed;
      if (pulse.progress >= 1) {
        pulse.progress = 0;
        pulse.edgeIndex =
          ambientPool[Math.floor(Math.random() * ambientPool.length)];
        pulse.dir = 1;
        pulse.speed =
          VIZ_MOTION.ambientPulseSpeed +
          Math.random() * VIZ_MOTION.ambientPulseSpeedRange;
        pulse.restUntil =
          clockRef.current +
          VIZ_MOTION.pulseRestMin +
          Math.random() * VIZ_MOTION.pulseRestRange;
      }

      const edge = edges[pulse.edgeIndex];
      if (!edge) {
        // A shrunken graph invalidates the stored index; pick a live edge.
        pulse.edgeIndex = ambientPool[Math.floor(Math.random() * ambientPool.length)] ?? 0;
        pulse.progress = 0;
        continue;
      }
      const from = pulse.dir === 1
        ? model.nodes[edge.sourceIndex].position
        : model.nodes[edge.targetIndex].position;
      const to = pulse.dir === 1
        ? model.nodes[edge.targetIndex].position
        : model.nodes[edge.sourceIndex].position;
      mesh.position.set(
        from[0] + (to[0] - from[0]) * pulse.progress,
        from[1] + (to[1] - from[1]) * pulse.progress,
        from[2] + (to[2] - from[2]) * pulse.progress,
      );
    }
  });

  if (reducedMotion || edges.length === 0) return null;

  return (
    <group>
      {Array.from({ length: count }, (_, i) => (
        <mesh
          key={i}
          ref={(mesh) => {
            pulseRefs.current[i] = mesh;
          }}
          geometry={geometry}
          material={material}
          visible={false}
          raycast={() => null}
        />
      ))}
    </group>
  );
}
