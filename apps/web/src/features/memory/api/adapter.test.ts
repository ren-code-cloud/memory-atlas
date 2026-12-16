import { describe, expect, it } from 'vitest';
import type { MemoryType } from '../model/types';
import { toViewGraph, toViewMemory, type BackendGraphEnvelope, type MemoryWithProvenance } from './adapter';
import { ENVELOPE, KESTREL_ID, ROOT_CAUSE_ID } from './fixtures';

const MEMORY_TYPES_VIEW: MemoryType[] = [
  'project', 'conversation', 'decision', 'learning', 'technical', 'testing', 'research',
];

describe('toViewGraph — real backend envelope normalization', () => {
  it('TEST 2: the transport envelope has no nodes/edges keys and never triggers undefined access', () => {
    expect(Object.keys(ENVELOPE)).toEqual(['memories', 'relationships']);
    expect(() => toViewGraph(ENVELOPE)).not.toThrow();
  });

  it('TEST 1: normalizes {memories, relationships} into the canonical frontend graph shape', () => {
    const graph = toViewGraph(ENVELOPE);
    expect(graph.nodes).toHaveLength(ENVELOPE.memories.length);
    expect(graph.edges).toHaveLength(ENVELOPE.relationships.length);
    for (const node of graph.nodes) {
      expect(node.memory).toBeDefined();
      expect(typeof node.degree).toBe('number');
    }
  });

  it('TEST 3: every node carries the fields BrainVisualization requires', () => {
    const graph = toViewGraph(ENVELOPE);
    for (const node of graph.nodes) {
      expect(typeof node.memory.id).toBe('string');
      expect(node.memory.title.length).toBeGreaterThan(0);
      expect(MEMORY_TYPES_VIEW).toContain(node.memory.type);
      // Placement is no longer transport data — the layout engine owns it.
      expect('position' in node.memory).toBe(false);
    }
    // Real project grouping signal survives the adapter (layout input).
    const scoped = graph.nodes.find((node) => node.memory.id === KESTREL_ID)!;
    expect(scoped.memory.projectId).toBe('01a032a1-7142-7578-8c04-bf1c586f9406');
    const global_ = graph.nodes.find((node) => node.memory.id === ROOT_CAUSE_ID)!;
    expect(global_.memory.projectId).toBeNull();
  });

  it('TEST 4: edges wire both endpoints and fan out symmetric connections with degrees', () => {
    const graph = toViewGraph(ENVELOPE);
    const byId = new Map(graph.nodes.map((node) => [node.memory.id, node]));

    expect(graph.edges).toHaveLength(1);
    const [edge] = graph.edges;
    expect(edge.source.memory.id).toBe(edge.target.memory.connections[0]);
    expect(edge.target.memory.id).toBe(edge.source.memory.connections[0]);

    const isolated = byId.get('01a032a1-7171-704e-8a99-692c943fea51')!;
    expect(isolated.memory.connections).toEqual([]);
    expect(isolated.degree).toBe(0);
  });

  it('preserves provenance, dates, and summaries required by the details panel', () => {
    const graph = toViewGraph(ENVELOPE);
    const employee = graph.nodes[0].memory as MemoryWithProvenance;
    expect(employee.date).toBe('2026-08-20');
    expect(employee.summary).toContain('403 on employee self endpoint');
    expect(employee.sources).toHaveLength(2);
    expect(employee.sources![0].recordId).toBe('01a032a1-7168-798f-862d-529c61507bb7');
  });

  it('preserves full approved Memory content for the details surface', () => {
    const view = toViewMemory({ ...ENVELOPE.memories[0], content: '# Durable knowledge\n\n## Evidence\n\nCaptured fact.' });
    expect(view.content).toContain('## Evidence');
    expect(view.content).toContain('Captured fact.');
  });

  it('never mutates the API response object', () => {
    const snapshot = structuredClone(ENVELOPE);
    toViewGraph(ENVELOPE);
    expect(ENVELOPE).toEqual(snapshot);
  });

  it('skips relationships whose endpoints are absent without discarding other nodes', () => {
    const withDangling: BackendGraphEnvelope = {
      memories: ENVELOPE.memories,
      relationships: [
        ...ENVELOPE.relationships,
        { sourceMemoryId: ENVELOPE.memories[0].id, targetMemoryId: 'ffffffff-ffff-ffff-ffff-ffffffffffff' },
      ],
    };
    const graph = toViewGraph(withDangling);
    expect(graph.nodes).toHaveLength(3);
    expect(graph.edges).toHaveLength(1);
  });
});
