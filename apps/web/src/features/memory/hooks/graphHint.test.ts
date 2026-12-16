import { describe, expect, it } from 'vitest';
import { describeGraphHint } from './graphHint';
import { toViewGraph } from '../api/adapter';
import { ENVELOPE } from '../api/fixtures';

const READY = toViewGraph(ENVELOPE);

describe('describeGraphHint — honest atlas status line', () => {
  it('TEST 7 (loading): an in-flight first load reports indexing', () => {
    const hint = describeGraphHint({
      data: null, isLoading: true, isError: false, isFetching: true, errorMessage: null,
    });
    expect(hint.kind).toBe('loading');
    expect(hint.text).toMatch(/Indexing memories/);
  });

  it('TEST 7 (ready): loaded data reports real node and edge counts', () => {
    const hint = describeGraphHint({
      data: READY, isLoading: false, isError: false, isFetching: false, errorMessage: null,
    });
    expect(hint.kind).toBe('ready');
    expect(hint.text).toContain(`${READY.nodes.length} memories`);
    expect(hint.text).toContain(`${READY.edges.length} connections`);
  });

  it('TEST 7 (error): a failed request never masquerades as endless indexing', () => {
    const hint = describeGraphHint({
      data: null,
      isLoading: false,
      isError: true,
      isFetching: false,
      errorMessage: 'API 500 /api/graph: internal_error',
    });
    expect(hint.kind).toBe('error');
    expect(hint.text).not.toMatch(/Indexing/i);
    expect(hint.text).toContain('could not be loaded');
    expect(hint.text).toContain('/api/graph');
  });

  it('TEST 7 (empty): a genuinely empty atlas is honest, never "0 memories" as ready', () => {
    const hint = describeGraphHint({
      data: { nodes: [], edges: [] },
      isLoading: false,
      isError: false,
      isFetching: false,
      errorMessage: null,
    });
    expect(hint.kind).toBe('empty');
    expect(hint.text).not.toMatch(/0 memories/);
    expect(hint.text).toMatch(/empty/i);
  });

  it('a retry refetch of a failed query shows loading again instead of a stale error', () => {
    const hint = describeGraphHint({
      data: null,
      isLoading: false,
      isError: true,
      isFetching: true,
      errorMessage: 'API 500 /api/graph: internal_error',
    });
    expect(hint.kind).toBe('loading');
  });

  it('data always wins once present, even if a previous attempt errored', () => {
    const hint = describeGraphHint({
      data: READY,
      isLoading: false,
      isError: false,
      isFetching: false,
      errorMessage: null,
    });
    expect(hint.kind).toBe('ready');
  });
});
