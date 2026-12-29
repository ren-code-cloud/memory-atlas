import { useEffect, useMemo, useRef } from 'react';
import { Canvas, useFrame, useThree } from '@react-three/fiber';
import { OrbitControls } from '@react-three/drei';
import type { HemisphereLight, DirectionalLight, Fog } from 'three';
import { Color } from 'three';
import { usePrefersReducedMotion } from '@/hooks/usePrefersReducedMotion';
import { useTheme } from '@/app/theme';
import type { MemoryGraph } from '@/features/memory/model/graph';
import { buildVisualizationModel } from './transform';
import { getVizPalette, VIZ_MOTION, type VizPalette } from './vizTheme';
import { MemoryBrain } from './MemoryBrain';
import { CameraDirector } from './CameraDirector';
import styles from './BrainVisualization.module.css';

interface BrainVisualizationProps {
  graph: MemoryGraph | null;
  isLoading: boolean;
  selectedId: string | null;
  highlightedIds: Set<string> | null;
  connectionsVisible: boolean;
  onSelect: (id: string) => void;
  compact: boolean;
  /** Allow pointer panning. The legacy explorer keeps the camera directed. */
  enablePan?: boolean;
}

/**
 * Blends the scene backdrop, haze, and light rig toward the active theme's
 * palette every frame. Theme switches therefore cross-fade the whole 3D
 * atmosphere — no remounting, no flicker, no graph recomputation.
 */
function ThemeBlend({ palette }: { palette: VizPalette }) {
  const scene = useThree((state) => state.scene);
  const hemiRef = useRef<HemisphereLight>(null);
  const keyRef = useRef<DirectionalLight>(null);
  const rimRef = useRef<DirectionalLight>(null);
  const backgroundRef = useRef(new Color(palette.background));
  const fogRef = useRef<Fog | null>(null);

  useEffect(() => {
    fogRef.current = (scene.fog as Fog) ?? null;
    if (scene.background instanceof Color) {
      backgroundRef.current = scene.background;
    }
  }, [scene]);

  useFrame((_, delta) => {
    const k = 1 - Math.pow(VIZ_MOTION.themeLerp, delta);

    if (scene.background instanceof Color) {
      scene.background.lerp(palette.background, k);
    }
    const fog = fogRef.current;
    if (fog) {
      fog.color.lerp(palette.fog, k);
      fog.near += (palette.fogNear - fog.near) * k;
      fog.far += (palette.fogFar - fog.far) * k;
    }

    const hemi = hemiRef.current;
    if (hemi) {
      hemi.color.lerp(palette.hemiSky, k);
      hemi.groundColor.lerp(palette.hemiGround, k);
      hemi.intensity += (palette.hemiIntensity - hemi.intensity) * k;
    }
    const key = keyRef.current;
    if (key) {
      key.color.lerp(palette.keyColor, k);
      key.intensity += (palette.keyIntensity - key.intensity) * k;
    }
    const rim = rimRef.current;
    if (rim) {
      rim.color.lerp(palette.rimColor, k);
      rim.intensity += (palette.rimIntensity - rim.intensity) * k;
    }
  });

  return (
    <>
      <hemisphereLight ref={hemiRef} intensity={palette.hemiIntensity} />
      <directionalLight ref={keyRef} position={[6, 8, 5]} intensity={palette.keyIntensity} />
      <directionalLight ref={rimRef} position={[-7, -3, -6]} intensity={palette.rimIntensity} />
    </>
  );
}

/**
 * Organism shell for the 3D memory brain. Owns the R3F Canvas, the themeed
 * deep-space surface, camera policy, and responsiveness; all scene logic
 * lives in MemoryBrain, and Reset/Fit/Focus transitions in CameraDirector.
 * The derived scene model (and its layout) is memoized on the graph identity
 * ONLY — switching themes never recomputes positions or remounts the graph.
 */
export function BrainVisualization({
  graph,
  isLoading,
  selectedId,
  highlightedIds,
  connectionsVisible,
  onSelect,
  compact,
  enablePan = false,
}: BrainVisualizationProps) {
  const reducedMotion = usePrefersReducedMotion();
  const { theme } = useTheme();
  const palette = getVizPalette(theme);

  const model = useMemo(
    () => (graph ? buildVisualizationModel(graph) : null),
    [graph],
  );

  if (!model) {
    return (
      <div className={styles.placeholder}>
        <span className={styles.loadingText}>
          {isLoading ? 'Indexing memories…' : null}
        </span>
      </div>
    );
  }

  return (
    <div className={styles.root} data-testid="brain-visualization">
      <Canvas
        dpr={[1, 2]}
        camera={{
          position: [0, 1.35, compact ? 13.4 : 10.8],
          fov: compact ? 46 : 42,
        }}
        gl={{ antialias: true }}
      >
        {/* Backdrop + matching haze; colors are blended per theme by
            ThemeBlend so distant memories melt into the volume. */}
        <color attach="background" args={[palette.background.getHex()]} />
        <fog attach="fog" args={[palette.fog.getHex(), palette.fogNear, palette.fogFar]} />

        <ThemeBlend palette={palette} />

        <MemoryBrain
          model={model}
          palette={palette}
          selectedId={selectedId}
          focusIds={highlightedIds}
          connectionsVisible={connectionsVisible}
          onSelect={onSelect}
          reducedMotion={reducedMotion}
          compact={compact}
        />

        <CameraDirector model={model} selectedId={selectedId} />

        <OrbitControls
          makeDefault
          target={[0, 0.05, 0]}
          enablePan={enablePan}
          enableZoom={!compact}
          minDistance={5.5}
          maxDistance={26}
          minPolarAngle={Math.PI * 0.18}
          maxPolarAngle={Math.PI * 0.78}
          enableDamping
          dampingFactor={0.08}
          rotateSpeed={0.55}
          zoomSpeed={0.65}
          autoRotate={!reducedMotion && selectedId === null}
          autoRotateSpeed={0.3}
        />
      </Canvas>
    </div>
  );
}
