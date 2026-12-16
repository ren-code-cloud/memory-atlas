import type { Feature, Project, ProjectId } from '../../../../../src/domain';
import type { FeatureRepository, ProjectRepository } from '../../../application/ports';
import { getPool } from '../connection';
import { rowToFeature, rowToProject } from '../mappers';

export class PostgresProjectRepository implements ProjectRepository {
  async create(project: Project): Promise<void> {
    await getPool().query(
      `INSERT INTO projects (id, name, description, status, created_at, updated_at)
       VALUES ($1, $2, $3, $4, $5, $6)`,
      [project.id, project.name, project.description ?? null, project.status,
        project.createdAt, project.updatedAt],
    );
  }

  async getById(id: ProjectId): Promise<Project | null> {
    const { rows } = await getPool().query('SELECT * FROM projects WHERE id = $1', [id]);
    return rows[0] ? rowToProject(rows[0]) : null;
  }

  async list(): Promise<Project[]> {
    const { rows } = await getPool().query('SELECT * FROM projects ORDER BY created_at');
    return rows.map(rowToProject);
  }
}

export class PostgresFeatureRepository implements FeatureRepository {
  async create(feature: Feature): Promise<void> {
    await getPool().query(
      'INSERT INTO features (id, project_id, name, description, status) VALUES ($1, $2, $3, $4, $5)',
      [feature.id, feature.projectId, feature.name, feature.description ?? null, feature.status],
    );
  }

  async listByProject(projectId: ProjectId): Promise<Feature[]> {
    const { rows } = await getPool()
      .query('SELECT * FROM features WHERE project_id = $1 ORDER BY name', [projectId]);
    return rows.map(rowToFeature);
  }
}
