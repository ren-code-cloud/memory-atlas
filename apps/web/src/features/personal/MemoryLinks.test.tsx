import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import type { MemoryGraphNode } from '@/features/memory/model/graph';
import { MemoryLinks } from './MemoryLinks';

afterEach(cleanup);

function node(id: string): MemoryGraphNode {
  return {
    degree: 1,
    memory: {
      id,
      title: id,
      summary: id + ' summary',
      type: 'decision',
      date: '2026-01-14',
      source: 'notes',
      tags: [],
      connections: [],
    },
  };
}

function setup() {
  const [current, check, batch] = ['Recovery', 'Health check', 'Batch'].map(node);
  const onOpen = vi.fn();
  render(
    <MemoryLinks
      current="Recovery"
      title="Recovery"
      onOpen={onOpen}
      graph={{
        nodes: [current, check, batch],
        edges: [
          {
            id: '1',
            source: check,
            target: current,
            origin: 'inferred',
            explanation: 'Shared SQLite tag',
            signals: ['embedding:0.86', 'shared_tags:sqlite,fts5'],
          },
          { id: '2', source: current, target: batch, origin: 'confirmed', kind: 'references' },
          { id: '3', source: check, target: batch, origin: 'inferred' },
        ],
      }}
    />,
  );
  return onOpen;
}

it('previews only adjacent inferred evidence and navigates on explicit open', () => {
  const open = setup();
  expect(screen.getByText('Inferred links (1)')).toBeTruthy();
  expect(screen.getByText('Shared tags · sqlite, fts5')).toBeTruthy();
  expect(screen.queryByText(/embedding:/)).toBeNull();
  fireEvent.click(screen.getByText('Health check'));
  expect(screen.getByText('Shared SQLite tag')).toBeTruthy();
  expect(screen.getByText('Health check summary')).toBeTruthy();
  expect(open).not.toHaveBeenCalled();
  fireEvent.click(screen.getByText(/Open memory/));
  expect(open).toHaveBeenCalledWith('Health check');
});

it('distinguishes confirmed links and returns focus on Escape', () => {
  setup();
  const button = screen.getByRole('button', { name: /Batch/ });
  fireEvent.click(button);
  expect(screen.getByText('Outgoing · references')).toBeTruthy();
  expect(screen.queryByText(/Unverified/)).toBeNull();
  fireEvent.keyDown(screen.getByText(/Close preview/), { key: 'Escape' });
  expect(document.activeElement).toBe(button);
  expect(screen.queryByText('Batch summary')).toBeNull();
});
