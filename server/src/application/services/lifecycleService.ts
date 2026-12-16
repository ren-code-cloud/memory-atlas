/** Applies the domain lifecycle policy, including supersedence. */
import { assertMemoryTransition, type LifecycleActor, type MemoryRelationship } from '../../../../src/domain';
import type { MemoryAtlasStore } from '../ports';
import { ConflictError, ForbiddenError, NotFoundError } from '../errors';
import type { Memory } from '../../../../src/domain';

export class LifecycleService {
  constructor(private readonly store: MemoryAtlasStore) {}

  async applyTransition(
    memoryId: string,
    to: Memory['status'],
    actor: LifecycleActor,
  ): Promise<Memory> {
    const memory = await this.store.memories.getById(memoryId);
    if (!memory) throw new NotFoundError('Memory', memoryId);
    assertMemoryTransition(memory.status, to, actor);
    await this.store.memories.setLifecycleStatus(memoryId, to);
    return (await this.store.memories.getById(memoryId))!;
  }

  /**
   * Records `successor supersedes predecessor` and flips the predecessor to
   * `superseded` in one transactional operation. The relationship must be
   * typed `supersedes` and point successor -> predecessor.
   *
   * GOVERNANCE GUARD (Phase 13 remediation): supersedence is a lifecycle
   * mutation, so only a HUMAN may assert it — exactly like the lifecycle route
   * and the Phase 9 decision ledger. AI analysis may propose the relationship
   * through human review, but an `ai_suggested` or `system` origin can never
   * flip canonical state. The guard fires before any write, so a rejection is
   * atomic by construction.
   */
  async applySupersedence(relationship: MemoryRelationship): Promise<void> {
    if (relationship.type !== 'supersedes') {
      throw new ConflictError('Supersedence requires a supersedes relationship');
    }
    if (relationship.origin !== 'human') {
      throw new ForbiddenError(
        `Supersedence requires human origin (got "${relationship.origin}"); ` +
        'a human must explicitly decide which knowledge replaces which.',
      );
    }
    const successor = await this.store.memories.getById(relationship.sourceMemoryId);
    if (!successor) throw new NotFoundError('Memory', relationship.sourceMemoryId);
    const predecessor = await this.store.memories.getById(relationship.targetMemoryId);
    if (!predecessor) throw new NotFoundError('Memory', relationship.targetMemoryId);

    // Domain gate before the transactional write.
    assertMemoryTransition(predecessor.status, 'superseded', 'system');

    try {
      await this.store.supersedence.applySupersedence(relationship, predecessor.id);
    } catch (error) {
      const message = (error as Error).message;
      if (
        message.includes('not active') ||
        message.includes('duplicate key') ||
        message.includes('reverse directional relationship')
      ) {
        throw new ConflictError(message);
      }
      throw error;
    }
  }
}
