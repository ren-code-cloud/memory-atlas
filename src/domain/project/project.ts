import type { FeatureId, IsoTimestamp, ProjectId } from '../shared/identifiers';

export const PROJECT_STATUSES = ['active', 'completed', 'archived'] as const;
export type ProjectStatus = (typeof PROJECT_STATUSES)[number];

/**
 * A body of work with a name. Primary context container for sessions and
 * project-scoped memories. A Project does NOT own memories directly — memories
 * reference it as context; it also does not own sessions' raw records beyond
 * aggregation for retrieval.
 */
export interface Project {
  id: ProjectId;
  name: string;
  description?: string;
  status: ProjectStatus;
  createdAt: IsoTimestamp;
  updatedAt: IsoTimestamp;
}

/**
 * An area of capability inside exactly one project ("Employee Management" in
 * HRIS). Exists to scope retrieval finer than a project and to express reuse of
 * knowledge across same-named feature areas in different projects.
 *
 * A Feature is NOT a Concept: it belongs to one project, while concepts are
 * cross-project (see docs/domain/PHASE2-DOMAIN-MODEL.md).
 */
export interface Feature {
  id: FeatureId;
  projectId: ProjectId;
  name: string;
  description?: string;
  status: ProjectStatus;
}
