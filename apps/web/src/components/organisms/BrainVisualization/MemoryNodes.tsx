import { useEffect, useMemo, useRef } from 'react';
import { useFrame } from '@react-three/fiber';
import { Billboard, Html } from '@react-three/drei';
import type { Group, InstancedMesh, Mesh } from 'three';
import {
  Color,
  MathUtils,
  Matrix4,
  MeshBasicMaterial,
  MeshStandardMaterial,
  Quaternion,
  SphereGeometry,
  Vector3,
} from 'three';
import type { VisualizationModel } from './transform';
import { VIZ_MOTION, type VizPalette } from './vizTheme';
import styles from './BrainVisualization.module.css';

export type MemoryNodeState =
  | 'selected'
  | 'connected'
  | 'hovered'
  | 'hoverLinked'
  | 'focused'
  | 'dimmed'
  | 'default';

/** Visual scale multipliers relative to each node's layout radius. */
const STATE_SCALE: Record<MemoryNodeState, number> = {
  selected: 1.5,
  connected: 1.2,
  hovered: 1.3,
  hoverLinked: 1.1,
  focused: 1.15,
  dimmed: 0.92,
  default: 1,
};

interface MemoryNodesProps {
  model: VisualizationModel;
  palette: VizPalette;
  selectedId: string | null;
  emphasisIds: Set<string> | null;
  focusIds: Set<string> | null;
  hoveredId: string | null;
  hoverNeighborIds: Set<string> | null;
  onHover: (id: string | null) => void;
  onSelect: (id: string) => void;
  reducedMotion: boolean;
}

export function resolveNodeState(
  id: string,
  selectedId: string | null,
  emphasisIds: Set<string> | null,
  focusIds: Set<string> | null,
  hoveredId: string | null,
  hoverNeighborIds: Set<string> | null,
): MemoryNodeState {
  if (selectedId !== null && id === selectedId) return 'selected';
  if (hoveredId !== null && id === hoveredId) return 'hovered';
  if (hoverNeighborIds !== null && hoverNeighborIds.has(id)) return 'hoverLinked';
  if (emphasisIds !== null && emphasisIds.has(id)) return 'connected';
  if (focusIds !== null && focusIds.has(id)) return 'focused';
  if (emphasisIds !== null || focusIds !== null) return 'dimmed';
  return 'default';
}

/**
 * The whole memory corpus rendered as ONE InstancedMesh — one draw call and
 * one shared material regardless of corpus size. Tone mapping is disabled on
 * the material so instance colors appear as authored (crisp type identity);
 * a small uniform emissive lift keeps shaded hemispheres from going black.
 *
 * State changes never re-render React: colors/scales ease imperatively toward
 * per-theme palette targets — which also makes THEME CHANGES a smooth color
 * transition for free.
 */
export function MemoryNodes({
  model,
  palette,
  selectedId,
  emphasisIds,
  focusIds,
  hoveredId,
  hoverNeighborIds,
  onHover,
  onSelect,
  reducedMotion,
}: MemoryNodesProps) {
  const meshRef = useRef<InstancedMesh>(null);
  const ringRef = useRef<Mesh>(null);
  const breatheRef = useRef<Group>(null);

  const geometry = useMemo(() => new SphereGeometry(1, 24, 18), []);
  const material = useMemo(
    () =>
      new MeshStandardMaterial({
        roughness: 0.42,
        metalness: 0.05,
        toneMapped: false,
        emissive: palette.nodeEmissive,
        emissiveIntensity: palette.nodeEmissiveIntensity,
      }),
    [], // material survives theme changes; emissive target is lerped below
  );

  const ringMaterial = useMemo(
    () =>
      new MeshBasicMaterial({
        color: palette.accent,
        transparent: true,
        opacity: 0.9,
        toneMapped: false,
        depthWrite: false,
      }),
    [],
  );

  useEffect(
    () => () => {
      geometry.dispose();
      material.dispose();
      ringMaterial.dispose();
    },
    [geometry, material, ringMaterial],
  );

  useEffect(() => {
    document.body.style.cursor = hoveredId !== null ? 'pointer' : '';
    return () => {
      document.body.style.cursor = '';
    };
  }, [hoveredId]);

  const count = model.nodes.length;

  const indexById = useMemo(() => {
    const map = new Map<string, number>();
    model.nodes.forEach((node, index) => map.set(node.id, index));
    return map;
  }, [model]);

  // Keep instance transforms synchronized with the current model and palette.
  useEffect(() => {
    const mesh = meshRef.current;
    if (!mesh) return;
    const matrix = new Matrix4();
    model.nodes.forEach((node, index) => {
      matrix.makeScale(node.radius, node.radius, node.radius);
      matrix.setPosition(node.position[0], node.position[1], node.position[2]);
      mesh.setMatrixAt(index, matrix);
      mesh.setColorAt(index, palette.tints[node.type]);
    });
    mesh.instanceMatrix.needsUpdate = true;
    if (mesh.instanceColor) mesh.instanceColor.needsUpdate = true;
  }, [model, count, palette]);

  // Per-instance working state so per-frame easing never allocates.
  const work = useMemo(
    () => ({
      colors: model.nodes.map((node) => palette.tints[node.type].clone()),
      scales: model.nodes.map((node) => node.radius),
      target: new Color(),
      matrix: new Matrix4(),
      scaleVec: new Vector3(),
      positionVec: new Vector3(),
    }),
    [model, palette],
  );

  useFrame(({ clock }, delta) => {
    const mesh = meshRef.current;
    if (!mesh || count === 0) return;

    const k = 1 - Math.pow(VIZ_MOTION.nodeLerp, delta);

    // Theme-reactive emissive (material-level, shared by all instances).
    material.emissive.lerp(palette.nodeEmissive, k);
    material.emissiveIntensity += (palette.nodeEmissiveIntensity - material.emissiveIntensity) * k;

    for (let index = 0; index < count; index += 1) {
      const node = model.nodes[index];
      const state = resolveNodeState(
        node.id,
        selectedId,
        emphasisIds,
        focusIds,
        hoveredId,
        hoverNeighborIds,
      );

      const targetScale = STATE_SCALE[state];

      const baseTint = palette.tints[node.type];
      switch (state) {
        case 'selected':
          work.target.copy(palette.accent);
          break;
        case 'hovered':
          work.target.copy(baseTint).lerp(COLOR_WHITE, 0.45);
          break;
        case 'connected':
          work.target.copy(palette.accentConnected);
          break;
        case 'hoverLinked':
          work.target.copy(baseTint).lerp(palette.accentConnected, 0.35);
          break;
        case 'focused':
          // Search matches keep their identity tint, lifted toward white.
          work.target.copy(baseTint).lerp(COLOR_WHITE, 0.35);
          break;
        case 'dimmed':
          // Melt toward the theme's dim tone but KEEP part of the identity —
          // unrelated memories recede without disappearing.
          work.target.copy(palette.dimTone).lerp(baseTint, palette.dimKeep);
          break;
        default:
          work.target.copy(baseTint);
          break;
      }

      work.colors[index].lerp(work.target, k);
      mesh.setColorAt(index, work.colors[index]);

      const goal = node.radius * targetScale;
      work.scales[index] = MathUtils.lerp(work.scales[index], goal, k);
      work.scaleVec.setScalar(work.scales[index]);
      work.positionVec.set(node.position[0], node.position[1], node.position[2]);
      work.matrix.compose(work.positionVec, IDENTITY_QUAT, work.scaleVec);
      mesh.setMatrixAt(index, work.matrix);
    }

    mesh.instanceMatrix.needsUpdate = true;
    if (mesh.instanceColor) mesh.instanceColor.needsUpdate = true;

    const rig = breatheRef.current;
    if (rig && !reducedMotion) {
      const breathe =
        1 +
        Math.sin(clock.elapsedTime * VIZ_MOTION.nodeBreathePeriod) * VIZ_MOTION.nodeBreathe;
      rig.scale.setScalar(breathe);
    }

    // Selection ring: a calm, settling pulse — presence without noise.
    const ring = ringRef.current;
    if (ring) {
      const pulse = reducedMotion
        ? 1
        : 1 +
          Math.sin(clock.elapsedTime * Math.PI * 2 * VIZ_MOTION.ringPulsePeriod) *
            VIZ_MOTION.ringPulseAmplitude;
      ring.scale.setScalar(pulse);
    }
  });

  const selectedNode =
    selectedId !== null ? model.nodes[indexById.get(selectedId) ?? -1] ?? null : null;

  // Labels only where they earn their pixels: hovered, selected, search hits.
  const labelIds = useMemo(() => {
    const ids = new Set<string>();
    if (hoveredId !== null) ids.add(hoveredId);
    if (selectedId !== null) ids.add(selectedId);
    if (focusIds !== null) for (const id of focusIds) ids.add(id);
    return [...ids].filter((id) => indexById.has(id));
  }, [hoveredId, selectedId, focusIds, indexById]);

  if (count === 0) return null;

  return (
    <group ref={breatheRef}>
      <instancedMesh
        key={count}
        ref={meshRef}
        args={[geometry, material, count]}
        frustumCulled={false}
        onPointerMove={(event) => {
          if (event.instanceId === undefined || event.instanceId === null) return;
          event.stopPropagation();
          const id = model.nodes[event.instanceId]?.id;
          if (id && id !== hoveredId) onHover(id);
        }}
        onPointerOut={() => onHover(null)}
        onClick={(event) => {
          if (event.instanceId === undefined || event.instanceId === null) return;
          event.stopPropagation();
          const id = model.nodes[event.instanceId]?.id;
          if (id) onSelect(id);
        }}
      />

      {selectedNode && (
        <Billboard position={selectedNode.position}>
          <mesh ref={ringRef} raycast={() => null} material={ringMaterial}>
            <ringGeometry args={[selectedNode.radius * 1.85, selectedNode.radius * 2.1, 48]} />
          </mesh>
        </Billboard>
      )}

      {labelIds.map((id) => {
        const node = model.nodes[indexById.get(id)!];
        return (
          <Html
            key={id}
            center
            position={[
              node.position[0],
              node.position[1] + node.radius + 0.22,
              node.position[2],
            ]}
            zIndexRange={[5, 0]}
          >
            <span className={styles.nodeLabel}>{node.title}</span>
          </Html>
        );
      })}
    </group>
  );
}

const COLOR_WHITE = new Color('#ffffff');
const IDENTITY_QUAT = new Quaternion();
