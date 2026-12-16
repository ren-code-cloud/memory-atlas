import type { MemoryAtlasStore } from '../../../application/ports';
import type { MemoryEmbeddingRepository } from '../../../application/ports';
import type { MemoryReuseFeedbackRepository } from '../../../application/ports';
import type { MemoryDecisionRepository } from '../../../application/ports';
import type { KnowledgeEvolutionReadPort, KnowledgeGraphReadPort } from '../../../application/ports';
import type { KnowledgeEvolutionService } from '../../../application/services/knowledgeEvolutionService';
import { PostgresFeatureRepository, PostgresProjectRepository } from './projectRepository';
import { PostgresMemoryRepository } from './memoryRepository';
import {
  PostgresRawRecordRepository,
  PostgresSessionRepository,
} from './sessionRepository';
import { PostgresRelationshipRepository } from './relationshipRepository';
import { PostgresSupersedenceRepository } from './supersedenceRepository';
import { PostgresMemoryEmbeddingRepository } from './memoryEmbeddingRepository';
import { PostgresMemoryReuseFeedbackRepository } from './memoryReuseFeedbackRepository';
import { PostgresMemoryDecisionRepository } from './memoryDecisionRepository';
import { PostgresKnowledgeEvolutionRepository } from './knowledgeEvolutionRepository';
import { PostgresKnowledgeGraphRepository } from './knowledgeGraphRepository';

/** Persistence factory for the application store and derived-data repositories. */
export function createPostgresStore(): MemoryAtlasStore {
  return {
    projects: new PostgresProjectRepository(),
    features: new PostgresFeatureRepository(),
    sessions: new PostgresSessionRepository(),
    rawRecords: new PostgresRawRecordRepository(),
    memories: new PostgresMemoryRepository(),
    relationships: new PostgresRelationshipRepository(),
    supersedence: new PostgresSupersedenceRepository(),
  };
}

/** Embeddings are derived data and use a separate repository. */
export function createMemoryEmbeddingRepository(): MemoryEmbeddingRepository {
  return new PostgresMemoryEmbeddingRepository();
}

/** Reuse feedback is evidence stored beside the canonical store. */
export function createMemoryReuseFeedbackRepository(): MemoryReuseFeedbackRepository {
  return new PostgresMemoryReuseFeedbackRepository();
}

/** Human decisions are audit records stored beside the canonical store. */
export function createMemoryDecisionRepository(): MemoryDecisionRepository {
  return new PostgresMemoryDecisionRepository();
}

/**
 * Phase 15 knowledge-graph reads. READ ONLY: this adapter has no write path, so
 * graph intelligence can never mutate canonical Memory or relationships.
 */
export function createKnowledgeGraphRepository(
  store: MemoryAtlasStore,
  evolution: KnowledgeEvolutionService,
): KnowledgeGraphReadPort {
  return new PostgresKnowledgeGraphRepository(store, evolution);
}

/**
 * Phase 13 knowledge-evolution analysis reads. READ ONLY: this adapter has no
 * write path, so evolution analysis can never mutate canonical Memory.
 */
export function createKnowledgeEvolutionRepository(): KnowledgeEvolutionReadPort {
  return new PostgresKnowledgeEvolutionRepository();
}
