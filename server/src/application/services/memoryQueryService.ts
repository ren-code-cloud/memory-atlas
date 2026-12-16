/** Read-side filters over full Memory aggregates. */
import type { Memory, MemoryRelationship, Project, Session } from '../../../../src/domain';
import type { MemoryAtlasStore } from '../ports';
import { normalizeTag } from '../../../../src/domain';
import { NotFoundError } from '../errors';

export interface MemoryQuery {
  projectId?: string | null;
  scope?: Memory['scope'];
  status?: Memory['status'];
  type?: Memory['type'];
  tag?: string;
  corpus?: Memory['corpus'] | 'all';
}

export class MemoryQueryService {
  constructor(private readonly store: MemoryAtlasStore) {}

  async listMemories(query: MemoryQuery): Promise<Memory[]> {
    let memories: Memory[];
    if (query.tag !== undefined) {
      memories = await this.store.memories.listByTag(normalizeTag(query.tag));
    } else if (query.projectId !== undefined) {
      memories = await this.store.memories.listByProject(query.projectId);
    } else {
      // Unscoped listing: union of project-scoped and global knowledge.
      const [projectScoped, global] = await Promise.all([
        this.store.projects.list().then((projects) =>
          Promise.all(projects.map((project) => this.store.memories.listByProject(project.id))),
        ),
        this.store.memories.listByProject(null),
      ]);
      memories = [...projectScoped.flat(), ...global];
    }

    return memories.filter((memory) =>
      (query.projectId === undefined || memory.projectId === query.projectId) &&
      (query.scope === undefined || memory.scope === query.scope) &&
      (query.status === undefined || memory.status === query.status) &&
      (query.type === undefined || memory.type === query.type) &&
      (query.corpus === undefined || query.corpus === 'all' || (memory.corpus ?? 'canonical') === query.corpus),
    );
  }

  /** Returns nodes and edges for the Atlas graph. */
  async getGraph(query: MemoryQuery = { corpus: 'canonical', status: 'active' }): Promise<{ memories: Memory[]; relationships: MemoryRelationship[] }> {
    const [memories, relationships] = await Promise.all([
      this.listMemories(query),
      this.store.relationships.listAll(),
    ]);
    const memoryIds = new Set(memories.map((memory) => memory.id));
    return {
      memories,
      relationships: relationships.filter((relationship) =>
        memoryIds.has(relationship.sourceMemoryId) && memoryIds.has(relationship.targetMemoryId)),
    };
  }

  async requireProject(projectId: string): Promise<Project> {
    const project = await this.store.projects.getById(projectId);
    if (!project) throw new NotFoundError('Project', projectId);
    return project;
  }

  async requireSession(sessionId: string): Promise<Session> {
    const session = await this.store.sessions.getById(sessionId);
    if (!session) throw new NotFoundError('Session', sessionId);
    return session;
  }
}
