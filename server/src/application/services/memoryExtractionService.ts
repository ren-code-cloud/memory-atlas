/** Validates and persists approved Memory aggregates. */
import { normalizeTag, validateMemory, type Memory } from '../../../../src/domain';
import type { MemoryAtlasStore } from '../ports';
import { DomainValidationError, NotFoundError, ValidationError } from '../errors';

export class MemoryExtractionService {
  constructor(private readonly store: MemoryAtlasStore) {}

  /**
   * Persists an approved memory. `memory` must be fully formed (ids assigned,
   * sources resolved). raw_record provenance is verified against actual
   * stored evidence before writing; tags are normalized to the domain contract.
   */
  async extract(memory: Memory): Promise<Memory> {
    const approved = await this.prepare(memory);
    if (await this.store.memories.getById(approved.id)) {
      throw new ValidationError(`Memory "${approved.id}" already exists`);
    }
    await this.store.memories.save(approved);
    return approved;
  }

  async prepare(memory: Memory): Promise<Memory> {
    const normalized: Memory = { ...memory, origin: memory.origin ?? 'human' };
    const violations = validateMemory(normalized);
    if (violations.length > 0) {
      throw new DomainValidationError('Memory failed domain validation', violations);
    }

    if (normalized.scope === 'project' && normalized.projectId !== null) {
      const project = await this.store.projects.getById(normalized.projectId);
      if (!project) throw new ValidationError(`Unknown project: ${normalized.projectId}`);
      for (const featureId of normalized.featureIds) {
        const feature = (await this.store.features.listByProject(normalized.projectId))
          .find((f) => f.id === featureId);
        if (!feature) throw new ValidationError(`Feature ${featureId} does not belong to project ${normalized.projectId}`);
      }
    }

    await this.assertProvenanceResolves(normalized);
    return { ...normalized, tags: [...new Set(normalized.tags.map(normalizeTag))] };
  }

  private async assertProvenanceResolves(memory: Memory): Promise<void> {
    const sessionCache = new Map<string, Set<string>>();
    for (const source of memory.sources) {
      if (source.kind !== 'raw_record') continue;
      const sessionId = source.sessionId;
      const recordId = source.recordId;
      if (!sessionId || !recordId) continue; // already caught by validateMemory
      let recordIds = sessionCache.get(sessionId);
      if (!recordIds) {
        const session = await this.store.sessions.getById(sessionId);
        if (!session) {
          throw new ValidationError(
            `Source ${source.id} cites unknown session ${sessionId}`,
          );
        }
        recordIds = new Set((await this.store.rawRecords.listBySession(sessionId)).map((r) => r.id));
        sessionCache.set(sessionId, recordIds);
      }
      if (!recordIds.has(recordId)) {
        throw new ValidationError(
          `Source ${source.id} cites record ${recordId} that does not exist in session ${sessionId}`,
        );
      }
    }
  }

  /** Full aggregate read used by API detail views. */
  async get(memoryId: string): Promise<Memory> {
    const memory = await this.store.memories.getById(memoryId);
    if (!memory) throw new NotFoundError('Memory', memoryId);
    return memory;
  }
}
