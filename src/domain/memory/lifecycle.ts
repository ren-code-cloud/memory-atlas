import type { MemoryStatus } from './memory';

/** Human-only restoration and semantic lifecycle transitions. */

/** Who is attempting a lifecycle change. AI actors may never restore truth. */
export type LifecycleActor = 'human' | 'ai' | 'system';

/**
 * Legal transitions by source state.
 *
 *  active     -> superseded | invalidated | archived
 *  superseded -> archived | active      (restore: human only)
 *  invalidated-> archived | active      (correction: human only)
 *  archived   -> active                 (restore: human only)
 */
export const MEMORY_LIFECYCLE_TRANSITIONS: Record<MemoryStatus, readonly MemoryStatus[]> = {
  active: ['superseded', 'invalidated', 'archived'],
  superseded: ['archived', 'active'],
  invalidated: ['archived', 'active'],
  archived: ['active'],
};

const HUMAN_ONLY_TARGETS: readonly MemoryStatus[] = ['active'];

export interface TransitionCheck {
  allowed: boolean;
  reason?: string;
}

export function canTransitionMemoryStatus(
  from: MemoryStatus,
  to: MemoryStatus,
  actor: LifecycleActor = 'human',
): TransitionCheck {
  if (!Object.prototype.hasOwnProperty.call(MEMORY_LIFECYCLE_TRANSITIONS, from)) {
    return { allowed: false, reason: `Unknown lifecycle state "${from}"` };
  }
  const targets = MEMORY_LIFECYCLE_TRANSITIONS[from];
  if (!targets.includes(to)) {
    return {
      allowed: false,
      reason: `Transition ${from} -> ${to} is not defined by the lifecycle policy`,
    };
  }
  if (HUMAN_ONLY_TARGETS.includes(to) && actor !== 'human') {
    return {
      allowed: false,
      reason: `Restoring truth (${from} -> ${to}) requires a human actor`,
    };
  }
  return { allowed: true };
}

export class MemoryTransitionError extends Error {
  constructor(
    public readonly from: MemoryStatus,
    public readonly to: MemoryStatus,
    public readonly actor: LifecycleActor,
    reason: string,
  ) {
    super(reason);
    this.name = 'MemoryTransitionError';
  }
}

export function assertMemoryTransition(
  from: MemoryStatus,
  to: MemoryStatus,
  actor: LifecycleActor = 'human',
): void {
  const result = canTransitionMemoryStatus(from, to, actor);
  if (!result.allowed) {
    throw new MemoryTransitionError(from, to, actor, result.reason ?? 'Illegal transition');
  }
}
