import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { createRef } from 'react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { MemorySearchResult } from '@/features/memory/model/graph';
import { SearchExperience } from './SearchExperience';

function result(overrides: Partial<MemorySearchResult> = {}): MemorySearchResult {
  return {
    memory: {
      id: '01a03c6c-0000-7000-8000-000000000001',
      title: 'Kontext relay drops messages under load',
      type: 'technical',
      date: '2026-08-26',
      summary: 'Messages drop when the relay is overloaded.',
      tags: ['retrieval'],
      source: 'chat',
      projectId: null,
      connections: [],
    },
    score: 0.93,
    matchType: 'exact',
    duplicateResultsCollapsed: 3,
    ...overrides,
  };
}

interface RenderArgs {
  results?: MemorySearchResult[];
  isSearching?: boolean;
  isError?: boolean;
  hasQuery?: boolean;
  onRetry?: () => void;
  onSelectMemory?: (id: string) => void;
}

function setup(args: RenderArgs = {}) {
  const onSelectMemory = args.onSelectMemory ?? vi.fn();
  const onRetry = args.onRetry ?? vi.fn();
  const inputRef = createRef<HTMLInputElement>();
  const utils = render(
    <SearchExperience
      query="kontext"
      onQueryChange={() => undefined}
      results={args.results ?? []}
      isSearching={args.isSearching ?? false}
      isError={args.isError ?? false}
      onRetry={onRetry}
      hasQuery={args.hasQuery ?? true}
      inputRef={inputRef}
      onSelectMemory={onSelectMemory}
    />,
  );
  // The results listbox opens when the search input gains focus.
  if (inputRef.current) fireEvent.focus(inputRef.current);
  return { ...utils, onSelectMemory, onRetry, inputRef };
}

afterEach(() => {
  cleanup();
});

describe('SearchExperience states', () => {
  it('shows a loading state while searching', () => {
    setup({ isSearching: true });
    expect(screen.getByLabelText('Searching memories')).toBeTruthy();
  });

  it('renders grouped results with the merged-duplicates badge', () => {
    setup({ results: [result()] });
    expect(screen.getByText('Kontext relay drops messages under load')).toBeTruthy();
    expect(screen.getByTitle('Identical duplicate captures merged into this result').textContent).toBe('+3');
  });

  it('omits the badge for ungrouped results', () => {
    setup({ results: [result({ duplicateResultsCollapsed: 0 })] });
    expect(screen.queryByTitle('Identical duplicate captures merged into this result')).toBeNull();
  });

  it('shows an honest empty state (no noise presented as results)', () => {
    setup({ results: [] });
    expect(screen.getByText('No relevant memories found.')).toBeTruthy();
  });

  it('distinguishes errors from empty results and retries', () => {
    const retry = vi.fn();
    render(
      <SearchExperience
        query="kontext"
        onQueryChange={() => undefined}
        results={[]}
        isSearching={false}
        isError
        onRetry={retry}
        hasQuery
        inputRef={createRef<HTMLInputElement>()}
        onSelectMemory={vi.fn()}
      />,
    );
    fireEvent.focus(screen.getByRole('combobox'));
    expect(screen.getByRole('alert').textContent).toContain('Search could not complete');
    fireEvent.click(screen.getByRole('button', { name: 'Retry search' }));
    expect(retry).toHaveBeenCalledTimes(1);
  });

  it('selects the active result with ArrowDown + Enter and closes the listbox', () => {
    const onSelectMemory = vi.fn();
    const { inputRef } = setup({
      results: [result(), result({
        memory: {
          id: '01a03c6c-0000-7000-8000-000000000002',
          title: 'Worker pool with adaptive sizing',
          type: 'decision',
          date: '2026-08-25',
          summary: 'Adaptive worker pool sizing.',
          tags: [],
          source: 'chat',
          projectId: null,
          connections: [],
        },
        matchType: 'lexical',
        duplicateResultsCollapsed: 0,
      })],
      onSelectMemory,
    });

    const input = inputRef.current!;
    fireEvent.keyDown(input, { key: 'ArrowDown' });
    fireEvent.keyDown(input, { key: 'Enter' });
    expect(onSelectMemory).toHaveBeenCalledWith('01a03c6c-0000-7000-8000-000000000001');
    expect(screen.queryByRole('listbox')).toBeNull();
  });
});
