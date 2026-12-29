import { useMemo, useRef } from 'react';
import { useFrame } from '@react-three/fiber';
import type { LineBasicMaterial } from 'three';
import { BufferAttribute, BufferGeometry } from 'three';
import type { VisualizationModel } from './transform';
import { VIZ_MOTION, type VizPalette } from './vizTheme';

interface ConnectionsProps {
  model: VisualizationModel;
  palette: VizPalette;
  /** Selected memory + direct connections, or null when nothing is selected. */
  emphasisIds: Set<string> | null;
  /** Hovered memory + direct connections, or null when nothing is hovered. */
  hoverIds: Set<string> | null;
  /** Search-result ids currently emphasized. */
  focusIds: Set<string> | null;
  connectionsVisible: boolean;
}

/**
 * Neural pathways between related memories, rendered as two layers so the
 * hierarchy is explicit:
 *
 *  - Base layer: every edge. Idle edges are clearly visible quiet ink (they
 *    must never disappear); while a selection is active unrelated edges
 *    recede; hovered/selected/search-adjacent edges lift.
 *  - Emphasis overlay: edges inside the active selection, in the warm accent
 *    at full strength on their own material.
 *
 * Color buffers rebuild only when emphasis or theme actually changes.
 */
export function Connections({
  model,
  palette,
  emphasisIds,
  hoverIds,
  focusIds,
  connectionsVisible,
}: ConnectionsProps) {
  const baseMaterialRef = useRef<LineBasicMaterial>(null);
  const accentMaterialRef = useRef<LineBasicMaterial>(null);

  // Static positions — the graph shape never changes after load.
  const positions = useMemo(() => {
    const array = new Float32Array(model.edges.length * 2 * 3);
    model.edges.forEach((edge, i) => {
      array.set(model.nodes[edge.sourceIndex].position, i * 6);
      array.set(model.nodes[edge.targetIndex].position, i * 6 + 3);
    });
    return array;
  }, [model]);

  const baseGeometry = useMemo(() => {
    const geo = new BufferGeometry();
    geo.setAttribute('position', new BufferAttribute(positions.slice(), 3));
    return geo;
  }, [positions]);

  // Accent overlay uses its own index buffer so emphasized edges can be any
  // subset, contiguous or not.
  const accentGeometry = useMemo(() => {
    const geo = new BufferGeometry();
    geo.setAttribute('position', new BufferAttribute(positions.slice(), 3));
    geo.setIndex(new BufferAttribute(new Uint16Array(0), 1));
    return geo;
  }, [positions]);

  const hasEmphasis = emphasisIds !== null;

  // Recolor the base layer and reindex the accent overlay when emphasis,
  // hover, or theme changes; no per-frame buffer work.
  useMemo(() => {
    const baseColors = new Float32Array(model.edges.length * 2 * 3);
    const color = palette.lineIdle.clone();
    const accentIndices: number[] = [];

    model.edges.forEach((edge, i) => {
      const source = model.nodes[edge.sourceIndex];
      const target = model.nodes[edge.targetIndex];

      const inSelectionEmphasis =
        emphasisIds !== null &&
        emphasisIds.has(source.id) &&
        emphasisIds.has(target.id);
      const inHover =
        hoverIds !== null && (hoverIds.has(source.id) || hoverIds.has(target.id));
      const inSearchFocus =
        focusIds !== null && (focusIds.has(source.id) || focusIds.has(target.id));

      const isInferred = edge.origin === 'inferred';

      if (inSelectionEmphasis) {
        // Confirmed edges brighten with the accent overlay; inferred edges
        // stay visibly softer so confirmed canonical links remain distinct.
        color.copy(palette.accentConnected);
        if (isInferred) {
          color.lerp(palette.lineIdle, 0.45);
        } else {
          accentIndices.push(i * 2, i * 2 + 1);
        }
      } else if (emphasisIds !== null) {
        color.copy(palette.lineDimmed);
      } else if (inHover) {
        color.copy(palette.accentConnected);
        if (isInferred) color.lerp(palette.lineIdle, 0.45);
      } else if (inSearchFocus) {
        color.copy(palette.accentConnected);
        if (isInferred) color.lerp(palette.lineIdle, 0.45);
      } else if (isInferred) {
        color.copy(palette.lineIdle).lerp(palette.lineDimmed, 0.42);
      } else {
        color.copy(palette.lineIdle);
      }

      baseColors.set([color.r, color.g, color.b], i * 6);
      baseColors.set([color.r, color.g, color.b], i * 6 + 3);
    });

    baseGeometry.setAttribute('color', new BufferAttribute(baseColors, 3));
    accentGeometry.setIndex(
      new BufferAttribute(new Uint16Array(accentIndices), 1),
    );
  }, [model, emphasisIds, hoverIds, focusIds, palette, baseGeometry, accentGeometry]);

  const baseTargetOpacity = !connectionsVisible
    ? 0.06
    : hasEmphasis || focusIds !== null
      ? palette.lineDimmedOpacity
      : palette.lineIdleOpacity;

  const accentTargetOpacity =
    !connectionsVisible || !hasEmphasis ? 0 : palette.lineAccentOpacity;

  useFrame((_, delta) => {
    const k = 1 - Math.pow(VIZ_MOTION.opacityLerp, delta);
    const base = baseMaterialRef.current;
    const accent = accentMaterialRef.current;
    if (base) {
      base.opacity += (baseTargetOpacity - base.opacity) * k;
      base.color.lerp(palette.lineIdle, k);
    }
    if (accent) {
      accent.opacity += (accentTargetOpacity - accent.opacity) * k;
      accent.color.lerp(palette.accent, k);
    }
  });

  return (
    <group>
      <lineSegments geometry={baseGeometry} frustumCulled={false} raycast={() => null}>
        <lineBasicMaterial
          ref={baseMaterialRef}
          vertexColors
          transparent
          opacity={baseTargetOpacity}
          toneMapped={false}
          depthWrite={false}
        />
      </lineSegments>

      <lineSegments geometry={accentGeometry} frustumCulled={false} raycast={() => null}>
        <lineBasicMaterial
          ref={accentMaterialRef}
          color={palette.accent}
          transparent
          opacity={0}
          toneMapped={false}
          depthWrite={false}
        />
      </lineSegments>
    </group>
  );
}
