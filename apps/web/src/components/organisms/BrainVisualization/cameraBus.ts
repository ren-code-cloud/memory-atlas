/**
 * Tiny imperative bus for camera commands. The DOM control rail (outside the
 * R3F Canvas) and the in-canvas CameraDirector must not share React state —
 * a custom event keeps both sides decoupled and testable.
 */

export type CameraAction = 'reset' | 'fit' | 'focus';

export interface CameraActionDetail {
  action: CameraAction;
  /** Optional explicit focus target (e.g. selection made from a list). */
  targetId?: string;
}

export const CAMERA_ACTION_EVENT = 'memory-atlas:camera-action';

export function dispatchCameraAction(action: CameraAction, targetId?: string): void {
  window.dispatchEvent(
    new CustomEvent<CameraActionDetail>(CAMERA_ACTION_EVENT, { detail: { action, targetId } }),
  );
}

export function onCameraAction(handler: (detail: CameraActionDetail) => void): () => void {
  const listener = (event: Event) => handler((event as CustomEvent<CameraActionDetail>).detail);
  window.addEventListener(CAMERA_ACTION_EVENT, listener);
  return () => window.removeEventListener(CAMERA_ACTION_EVENT, listener);
}
