import { useEffect, useMemo, useRef } from 'react';
import { Canvas, useFrame, useThree } from '@react-three/fiber';
import { OrbitControls } from '@react-three/drei';
import type { HemisphereLight, DirectionalLight, Fog } from 'three';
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
  paused?: boolean;
}

/**
 * Blends the scene haze and light rig toward the active theme's
 * palette every frame. Theme switches therefore cross-fade the whole 3D
 * atmosphere — no remounting, no flicker, no graph recomputation.
 */
function ThemeBlend({ palette }: { palette: VizPalette }) {
  const scene = useThree((state) => state.scene);
  const hemiRef = useRef<HemisphereLight>(null);
  const keyRef = useRef<DirectionalLight>(null);
  const rimRef = useRef<DirectionalLight>(null);
  const fogRef = useRef<Fog | null>(null);

  useEffect(() => {
    fogRef.current = (scene.fog as Fog) ?? null;
  }, [scene]);

  useFrame((_, delta) => {
    const k = 1 - Math.pow(VIZ_MOTION.themeLerp, delta);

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
  paused = false,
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
    <div className={styles.root} data-theme={theme} data-testid="brain-visualization">
      <div className={styles.terrain} aria-hidden="true">
        <svg viewBox="-500 -500 1000 1000" fill="none" stroke="currentColor">
          {Array.from({ length: 32 }, (_, i) => (
            <path
              key={i}
              transform={`rotate(${i * 1.6}) scale(${0.26 + i * 0.032})`}
              d="M0 -372 C184 -406 239 -260 325 -159 S433 87 298 206 S122 377 -41 362 S-279 308 -335 155 S-396 -99 -273 -205 S-138 -346 0 -372Z"
              vectorEffect="non-scaling-stroke"
            />
          ))}
        </svg>
      </div>
      <Canvas
        frameloop={paused ? 'never' : 'always'}
        dpr={[1, 2]}
        camera={{
          position: [0, 1.35, compact ? 13.4 : 10.8],
          fov: compact ? 46 : 42,
        }}
        gl={{ antialias: true, alpha: true }}
      >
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
