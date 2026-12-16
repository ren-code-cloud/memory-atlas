import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { useFrame } from '@react-three/fiber';
import type { Group } from 'three';
import type { VisualizationModel } from './transform';
import { getSelectionEmphasisIds } from './transform';
import { VIZ_MOTION, type VizPalette } from './vizTheme';
import { AmbientField } from './AmbientField';
import { Connections } from './Connections';
import { MemoryNodes } from './MemoryNodes';
import { SynapsePulses } from './SynapsePulses';

interface MemoryBrainProps {
  model: VisualizationModel;
  palette: VizPalette;
  selectedId: string | null;
  /** Search-result memory ids currently emphasized. */
  focusIds: Set<string> | null;
  connectionsVisible: boolean;
  onSelect: (id: string) => void;
  reducedMotion: boolean;
  compact: boolean;
}

/**
 * Gentle pointer parallax: the whole brain eases a few degrees toward the
 * cursor, so the volume feels like a spatial object you are peering into.
 * Deliberately far subtler than the orbit controls — framing never breaks.
 */
function ParallaxRig({
  reducedMotion,
  children,
}: {
  reducedMotion: boolean;
  children: React.ReactNode;
}) {
  const rigRef = useRef<Group>(null);

  useFrame(({ pointer }, delta) => {
    const rig = rigRef.current;
    if (!rig) return;

    let targetY = 0;
    let targetX = 0;
    if (!reducedMotion) {
      // Pointer is normalized -1..1 across the canvas.
      targetY = -pointer.x * VIZ_MOTION.parallaxTiltY;
      targetX = -pointer.y * VIZ_MOTION.parallaxTiltX;
    }
    const k = 1 - Math.pow(VIZ_MOTION.parallaxSmoothing, delta);
    rig.rotation.y += (targetY - rig.rotation.y) * k;
    rig.rotation.x += (targetX - rig.rotation.x) * k;
  });

  return <group ref={rigRef}>{children}</group>;
}

/**
 * One-shot entrance: the brain settles from 93% to full scale with an ease-out.
 * A single animated group — no per-node work, no React state, self-terminating.
 */
function RevealRig({
  reducedMotion,
  children,
}: {
  reducedMotion: boolean;
  children: React.ReactNode;
}) {
  const rigRef = useRef<Group>(null);
  const elapsedRef = useRef(0);
  const settledRef = useRef(false);

  useFrame((_, delta) => {
    const rig = rigRef.current;
    if (!rig || settledRef.current) return;
    if (reducedMotion) {
      rig.scale.setScalar(1);
      settledRef.current = true;
      return;
    }
    elapsedRef.current = Math.min(elapsedRef.current + delta, VIZ_MOTION.revealDuration);
    const t = elapsedRef.current / VIZ_MOTION.revealDuration;
    const eased = 1 - Math.pow(1 - t, 3);
    rig.scale.setScalar(VIZ_MOTION.revealFromScale + (1 - VIZ_MOTION.revealFromScale) * eased);
    if (t >= 1) settledRef.current = true;
  });

  return (
    <group ref={rigRef} scale={reducedMotion ? 1 : VIZ_MOTION.revealFromScale}>
      {children}
    </group>
  );
}

/**
 * Scene composition root. Owns the emphasis model (single source of truth:
 * the application's selected memory) and layers the brain:
 * ambient dust volume → connections → synapse pulses → memory nodes.
 * Hover state is scene-local and feeds BOTH nodes and edges; selection
 * always flows through the app state.
 */
export function MemoryBrain({
  model,
  palette,
  selectedId,
  focusIds,
  connectionsVisible,
  onSelect,
  reducedMotion,
  compact,
}: MemoryBrainProps) {
  const [hoveredId, setHoveredId] = useState<string | null>(null);
  const [revealed, setRevealed] = useState(false);

  const emphasisIds = useMemo(
    () => getSelectionEmphasisIds(model, selectedId),
    [model, selectedId],
  );

  // Hover emphasis: the hovered memory plus its real neighbors.
  const hoverIds = useMemo(() => {
    if (hoveredId === null) return null;
    const ids = new Set<string>([hoveredId]);
    const neighbors = model.adjacency.get(hoveredId);
    if (neighbors) for (const id of neighbors) ids.add(id);
    return ids;
  }, [model, hoveredId]);

  const hoverNeighborIds = useMemo(() => {
    if (hoveredId === null) return null;
    return model.adjacency.get(hoveredId) ?? new Set<string>();
  }, [model, hoveredId]);

  const handleHover = useCallback((id: string | null) => setHoveredId(id), []);

  // The reveal rig unmounts its per-frame work once settled.
  useEffect(() => {
    if (!revealed) {
      const timer = window.setTimeout(() => setRevealed(true), VIZ_MOTION.revealDuration * 1000 + 100);
      return () => window.clearTimeout(timer);
    }
  }, [revealed]);

  const brain = (
    <>
      <AmbientField palette={palette} compact={compact} reducedMotion={reducedMotion} />

      <Connections
        model={model}
        palette={palette}
        emphasisIds={emphasisIds}
        hoverIds={hoverIds}
        focusIds={focusIds}
        connectionsVisible={connectionsVisible}
      />

      <SynapsePulses
        model={model}
        palette={palette}
        emphasisIds={emphasisIds}
        selectedId={selectedId}
        reducedMotion={reducedMotion}
        compact={compact}
      />

      <MemoryNodes
        model={model}
        palette={palette}
        selectedId={selectedId}
        emphasisIds={emphasisIds}
        focusIds={focusIds}
        hoveredId={hoveredId}
        hoverNeighborIds={hoverNeighborIds}
        onHover={handleHover}
        onSelect={onSelect}
        reducedMotion={reducedMotion}
      />
    </>
  );

  return (
    <ParallaxRig reducedMotion={reducedMotion}>
      {revealed ? brain : <RevealRig reducedMotion={reducedMotion}>{brain}</RevealRig>}
    </ParallaxRig>
  );
}
