import { expect, it } from 'vitest';
import { toGraph, toMemory, toSearchResults } from './adapters';
import type { GraphEnvelope, MemorySummary, SearchResult } from './types';

const summary: MemorySummary = {
  id: 'm-1',
  title: 'A memory',
  summary: 'short',
  knowledgeType: 'technical_knowledge',
  importance: 'high',
  confidence: 0.8,
  tags: ['rust'],
  featureIds: [],
  scope: 'project',
  projectId: 'p-1',
  lifecycle: 'active',
  revision: 2,
  createdAt: '2026-12-23T10:00:00Z',
  updatedAt: '2026-12-23T10:00:00Z',
  origin: 'personal',
};

it('maps a summary into the explorer view model without inventing fields', () => {
  const memory = toMemory(summary, ['m-2']);
  expect(memory.id).toBe('m-1');
  expect(memory.type).toBe('technical');
  expect(memory.projectId).toBe('p-1');
  expect(memory.connections).toEqual(['m-2']);
  expect(memory.tags).toEqual(['rust']);
});

it('maps unknown knowledge types to the technical view type', () => {
  expect(toMemory({ ...summary, knowledgeType: 'procedure' }).type).toBe('technical');
  expect(toMemory({ ...summary, knowledgeType: 'lesson' }).type).toBe('learning');
});

it('builds graph nodes and edges only from returned relationships', () => {
  const second: MemorySummary = { ...summary, id: 'm-2', title: 'Second' };
  const envelope: GraphEnvelope = {
    memories: [summary, second],
    relationships: [{ sourceMemoryId: 'm-1', targetMemoryId: 'm-2', kind: 'references' }],
    truncated: false,
  };
  const graph = toGraph(envelope);
  expect(graph.nodes.map((node) => node.memory.id)).toEqual(['m-1', 'm-2']);
  expect(graph.nodes[0]?.memory.connections).toEqual(['m-2']);
  expect(graph.edges).toHaveLength(1);
  expect(graph.edges[0]?.id).toBe('confirmed:references:m-1->m-2');
});

it('assigns distinct ids when multiple edge kinds connect the same two nodes', () => {
  const second: MemorySummary = { ...summary, id: 'm-2', title: 'Second' };
  const envelope: GraphEnvelope = {
    memories: [summary, second],
    relationships: [
      { sourceMemoryId: 'm-1', targetMemoryId: 'm-2', kind: 'references', origin: 'confirmed' },
      { sourceMemoryId: 'm-1', targetMemoryId: 'm-2', kind: 'supports', origin: 'confirmed' },
      { sourceMemoryId: 'm-1', targetMemoryId: 'm-2', kind: 'related', origin: 'inferred' },
    ],
    truncated: false,
  };
  const graph = toGraph(envelope);
  expect(graph.edges.map((edge) => edge.id)).toEqual([
    'confirmed:references:m-1->m-2',
    'confirmed:supports:m-1->m-2',
    'inferred:related:m-1->m-2',
  ]);
});

it('drops edges whose target is outside the bounded page', () => {
  const envelope: GraphEnvelope = {
    memories: [summary],
    relationships: [{ sourceMemoryId: 'm-1', targetMemoryId: 'missing', kind: 'references' }],
    truncated: true,
  };
  const graph = toGraph(envelope);
  expect(graph.edges).toHaveLength(0);
  expect(graph.nodes[0]?.degree).toBe(1);
});

it('maps search results without a fabricated relevance score', () => {
  const results: SearchResult[] = [
    {
      memory: {
        id: 'm-1',
        title: 'A memory',
        summary: 'short',
        knowledgeType: 'lesson',
        importance: 'medium',
        tags: [],
        projectId: null,
        revision: 1,
        createdAt: '2026-12-23T10:00:00Z',
      },
      snippet: 'matched text',
      source: 'keyword',
    },
  ];
  const mapped = toSearchResults(results);
  expect(mapped).toHaveLength(1);
  expect(mapped[0]?.score).toBe(0);
  expect(mapped[0]?.memory.type).toBe('learning');
  expect(mapped[0]?.source).toBe('keyword');
});

it('passes semantic and both provenance through without inventing scores', () => {
  const base = {
    id: 'm-1',
    title: 'A memory',
    summary: 'short',
    knowledgeType: 'lesson' as const,
    importance: 'medium' as const,
    tags: [],
    projectId: null,
    revision: 1,
    createdAt: '2026-12-23T10:00:00Z',
  };
  const mapped = toSearchResults([
    { memory: base, snippet: 'a', source: 'semantic' },
    { memory: { ...base, id: 'm-2' }, snippet: 'b', source: 'both' },
  ]);
  expect(mapped.map((result) => result.source)).toEqual(['semantic', 'both']);
  expect(mapped.every((result) => result.score === 0)).toBe(true);
});
