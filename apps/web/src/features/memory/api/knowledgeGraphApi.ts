/** Phase 15 knowledge graph transport for the memory-explorer details surface. */
import { apiFetch } from '@/lib/apiBase';
import type { KnowledgeGraphSnapshotView } from '@/features/archive';

/**
 * Read-only snapshot fetch. The server derives the view on demand from stored
 * evidence within its own traversal limits and project scope — the client
 * never expands the graph itself and sends only the seed memory id.
 */
export async function fetchKnowledgeGraphSnapshot(memoryId: string): Promise<KnowledgeGraphSnapshotView> {
  return apiFetch<KnowledgeGraphSnapshotView>(
    `/api/knowledge-graph/${memoryId}`,
  );
}
