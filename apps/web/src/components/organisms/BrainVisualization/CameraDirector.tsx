import { useCallback, useEffect, useLayoutEffect, useMemo, useRef } from 'react';
import { useFrame, useThree } from '@react-three/fiber';
import type { OrbitControls as OrbitControlsImpl } from 'three-stdlib';
import { Vector3 } from 'three';
import type { VisualizationModel } from './transform';
import { VIZ_MOTION } from './vizTheme';
import { onCameraAction } from './cameraBus';

/** Canonical overview framing (matches the initial camera pose). */
const HOME_POSITION = new Vector3(0, 1.35, 10.8);
const HOME_TARGET = new Vector3(0, 0.05, 0);
const FOCUS_DISTANCE = 6.5;

interface CameraDirectorProps {
  model: VisualizationModel;
  /** Current selection — read at action time via a ref, not re-subscription. */
  selectedId: string | null;
}

/**
 * Drives Reset / Fit / Focus camera transitions. Lives INSIDE the Canvas so
 * it can animate the default OrbitControls directly; commands arrive via the
 * `cameraBus` custom events from the DOM control rail. Transitions ease with
 * the shared motion damping and self-terminate when settled.
 */
export function CameraDirector({ model, selectedId }: CameraDirectorProps) {
  const camera = useThree((state) => state.camera);
  const controls = useThree((state) => state.controls) as OrbitControlsImpl | null;
  const size = useThree((state) => state.size);
  // Preserve the horizontal field of view as the inspector opens, without
  // resetting the user's orbit, target or distance.
  const aspect = size.width / Math.max(1, size.height);
  const zoom = Math.min(1, Math.max(0.01, aspect / 1.18));
  useLayoutEffect(() => {
    camera.zoom = zoom;
    camera.updateProjectionMatrix();
  }, [camera, zoom]);

  // Actual layout framing: bounding sphere of the real node positions.
  const sphere = useMemo(() => boundingSphereOf(model), [model]);

  const animationRef = useRef<{ position: Vector3; target: Vector3 } | null>(null);
  const selectedIdRef = useRef(selectedId);
  selectedIdRef.current = selectedId;

  const frameDistance = useCallback(
    (radius: number): number => {
      const perspective = camera as PerspectiveCameraLike;
      const vfov = 2 * Math.atan(Math.tan(((perspective.fov ?? 42) * Math.PI) / 360) / zoom);
      const hfov = 2 * Math.atan(Math.tan(vfov / 2) * aspect);
      const limiting = Math.min(vfov, hfov);
      return Math.min(30, Math.max(7, radius / Math.tan(limiting / 2)));
    },
    [camera, aspect, zoom],
  );

  useEffect(() => {
    return onCameraAction(({ action, targetId }) => {
      const target = new Vector3();
      const position = new Vector3();

      if (action === 'reset') {
        target.copy(HOME_TARGET);
        position.copy(HOME_POSITION);
      } else if (action === 'fit') {
        target.copy(sphere.center);
        position
          .set(0, 0.28, 1)
          .normalize()
          .multiplyScalar(frameDistance(sphere.radius))
          .add(target);
      } else {
        // Focus selection: keep the current viewing direction, move in to a
        // comfortable reading distance around the selected node (an explicit
        // targetId wins — e.g. a selection made from the Recent list before
        // app state has re-rendered).
        const id = targetId ?? selectedIdRef.current;
        const index = id ? model.nodes.findIndex((node) => node.id === id) : -1;
        if (index < 0 || !controls) return;
        const node = model.nodes[index];
        target.set(node.position[0], node.position[1], node.position[2]);
        const direction = new Vector3().subVectors(camera.position, target).normalize();
        if (direction.lengthSq() < 1e-6) direction.set(0, 0.2, 1);
        position.copy(direction.multiplyScalar(FOCUS_DISTANCE).add(target));
      }

      animationRef.current = { position, target };
    });
  }, [camera, controls, model, sphere, frameDistance]);

  useFrame((_, delta) => {
    const animation = animationRef.current;
    if (!animation || !controls) return;

    const k = 1 - Math.pow(VIZ_MOTION.cameraLerp, delta);
    camera.position.lerp(animation.position, k);
    controls.target.lerp(animation.target, k);
    controls.update();

    if (
      camera.position.distanceTo(animation.position) < 0.03 &&
      controls.target.distanceTo(animation.target) < 0.03
    ) {
      animationRef.current = null;
    }
  });

  return null;
}

interface PerspectiveCameraLike {
  fov?: number;
}

function boundingSphereOf(model: VisualizationModel): { center: Vector3; radius: number } {
  if (model.nodes.length === 0) {
    return { center: new Vector3(0, 0, 0), radius: 6 };
  }
  const min = new Vector3(Infinity, Infinity, Infinity);
  const max = new Vector3(-Infinity, -Infinity, -Infinity);
  for (const node of model.nodes) {
    min.x = Math.min(min.x, node.position[0]);
    min.y = Math.min(min.y, node.position[1]);
    min.z = Math.min(min.z, node.position[2]);
    max.x = Math.max(max.x, node.position[0]);
    max.y = Math.max(max.y, node.position[1]);
    max.z = Math.max(max.z, node.position[2]);
  }
  const center = new Vector3().addVectors(min, max).multiplyScalar(0.5);
  let radius = 0;
  for (const node of model.nodes) {
    const distance = center.distanceTo(
      new Vector3(node.position[0], node.position[1], node.position[2]),
    );
    if (distance > radius) radius = distance;
  }
  // Pad so halos and labels breathe inside the frame.
  return { center, radius: Math.max(radius + 0.9, 3) };
}
