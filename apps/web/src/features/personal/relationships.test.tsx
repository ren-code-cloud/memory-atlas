import { describe, expect, it } from 'vitest';
import { toGraph } from './adapters';
import { buildVisualizationModel } from '@/components/organisms/BrainVisualization/transform';
import type { GraphEnvelope } from './types';

function sampleEnvelope(): GraphEnvelope {
  return {
    memories: [
      {
        id: 'm-1',
        title: 'SQLite WAL recovery',
        summary: 'Bounded FTS5 recovery.',
        knowledgeType: 'decision',
        importance: 'high',
        scope: 'project',
        projectId: 'proj-alpha',
        tags: ['sqlite', 'indexing'],
        featureIds: [],
        confidence: 0.9,
        lifecycle: 'active',
        origin: 'human',
        revision: 1,
        createdAt: '2026-12-28T00:00:00Z',
        updatedAt: '2026-12-28T00:00:00Z',
      },
      {
        id: 'm-2',
        title: 'WAL reader constraint',
        summary: 'Never block readers.',
        knowledgeType: 'constraint',
        importance: 'high',
        scope: 'project',
        projectId: 'proj-alpha',
        tags: ['sqlite', 'indexing'],
        featureIds: [],
        confidence: 0.9,
        lifecycle: 'active',
        origin: 'human',
        revision: 1,
        createdAt: '2026-12-28T00:00:00Z',
        updatedAt: '2026-12-28T00:00:00Z',
      },
      {
        id: 'm-3',
        title: 'Background worker design',
        summary: 'Heals stale FTS5 overlays.',
        knowledgeType: 'solution',
        importance: 'medium',
        scope: 'project',
        projectId: 'proj-alpha',
        tags: ['sqlite', 'indexing'],
        featureIds: [],
        confidence: 0.9,
        lifecycle: 'active',
        origin: 'human',
        revision: 1,
        createdAt: '2026-12-28T00:00:00Z',
        updatedAt: '2026-12-28T00:00:00Z',
      },
    ],
    relationships: [
      {
        sourceMemoryId: 'm-2',
        targetMemoryId: 'm-1',
        kind: 'depends_on',
        origin: 'confirmed',
        confidence: 1,
        explanation: 'Confirmed canonical link (depends_on) in Markdown',
        signals: ['explicit_link'],
      },
      {
        sourceMemoryId: 'm-1',
        targetMemoryId: 'm-3',
        kind: 'semantic_similarity',
        origin: 'inferred',
        confidence: 0.86,
        explanation: 'Local embedding similarity 0.86; shared tags: sqlite, indexing',
        signals: ['embedding:0.86', 'shared_tags:sqlite,indexing'],
      },
      // Duplicate symmetric inferred edge -> must be deduplicated.
      {
        sourceMemoryId: 'm-3',
        targetMemoryId: 'm-1',
        kind: 'semantic_similarity',
        origin: 'inferred',
        confidence: 0.86,
        explanation: 'Duplicate reverse edge',
        signals: ['embedding:0.86'],
      },
      // Stale edge pointing to an archived/missing node -> must be dropped.
      {
        sourceMemoryId: 'm-1',
        targetMemoryId: 'm-archived',
        kind: 'related_to',
        origin: 'confirmed',
        confidence: 1,
        explanation: 'Stale target',
        signals: ['explicit_link'],
      },
    ],
    truncated: false,
    meta: {
      confirmedCount: 1,
      inferredCount: 1,
      semanticEmbeddingsUsed: true,
      bounded: false,
    },
  };
}

describe('MA-DAILY-06 derived relationship graph adapters and visualization model', () => {
  it('deduplicates symmetric edges, drops stale targets, and preserves confirmed vs inferred metadata', () => {
    const graph = toGraph(sampleEnvelope(), 'all');
    expect(graph.nodes).toHaveLength(3);
    expect(graph.edges).toHaveLength(2);

    const confirmed = graph.edges.find((e) => e.origin === 'confirmed');
    const inferred = graph.edges.find((e) => e.origin === 'inferred');
    expect(confirmed?.kind).toBe('depends_on');
    expect(inferred?.kind).toBe('semantic_similarity');
    expect(inferred?.confidence).toBe(0.86);
    expect(inferred?.explanation).toContain('Local embedding similarity 0.86');

    const viz = buildVisualizationModel(graph);
    expect(viz.edges).toHaveLength(2);
    expect(viz.edges.map((e) => e.origin).sort()).toEqual(['confirmed', 'inferred']);
    expect(viz.adjacency.get('m-1')?.has('m-3')).toBe(true);
    expect(viz.adjacency.get('m-1')?.has('m-archived')).toBe(false);
  });

  it('filters edges cleanly by relationship origin (confirmed vs inferred)', () => {
    const confirmedOnly = toGraph(sampleEnvelope(), 'confirmed');
    expect(confirmedOnly.edges).toHaveLength(1);
    expect(confirmedOnly.edges[0].origin).toBe('confirmed');

    const inferredOnly = toGraph(sampleEnvelope(), 'inferred');
    expect(inferredOnly.edges).toHaveLength(1);
    expect(inferredOnly.edges[0].origin).toBe('inferred');
  });
});
