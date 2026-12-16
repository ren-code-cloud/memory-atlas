import { describe, expect, it } from 'vitest';
import { render, screen, within } from '@testing-library/react';
import { createElement } from 'react';
import { AgentContextPanel } from './AgentContextPanel';
import type { AgentContextItemView } from './agentContextTypes';

const MEMORY_ID = '01a03cc1-1000-7000-8000-000000000001';

function item(over: Partial<AgentContextItemView> = {}): AgentContextItemView {
  return {
    rank: 1,
    memoryId: MEMORY_ID,
    type: 'technical_knowledge',
    title: 'PostgreSQL is the persistence layer',
    summary: 'Use PostgreSQL.',
    content: 'The full statement.',
    tags: [],
    similarity: 0.82,
    currentness: 'current',
    provenance: { sources: [{ kind: 'raw_record', role: 'primary', sessionId: '01a03cc1-2000-7000-8000-0000000000aa', recordId: 'rec-1' }], retrievedVia: { provider: 'p', model: 'm' } },
    ...over,
  };
}

describe('AgentContextPanel', () => {
  it('shows currentness prominently and never labels history as guidance', () => {
    render(createElement(AgentContextPanel, {
      items: [
        item({ memoryId: 'a', currentness: 'current' }),
        item({ rank: 2, memoryId: 'b', title: 'Old approach', currentness: 'superseded' }),
        item({ rank: 3, memoryId: 'c', title: 'Retired runbook', currentness: 'deprecated' }),
        item({ rank: 4, memoryId: 'd', title: 'Contested policy', currentness: 'conflicted' }),
      ],
    }));
    const panel = screen.getByLabelText('Agent context');
    expect(within(panel).getByText('Current guidance')).toBeTruthy();
    expect(within(panel).getByText('Superseded — do not treat as current')).toBeTruthy();
    expect(within(panel).getByText('Deprecated — should no longer be used')).toBeTruthy();
    expect(within(panel).getByText('Contested — later evidence disagrees')).toBeTruthy();
  });

  it('distinguishes real reuse from delivery-only exposure', () => {
    render(createElement(AgentContextPanel, {
      items: [
        item({ memoryId: 'a', evolution: { signals: ['reused', 'validated'], conflicts: [], eventCount: 3 } }),
        item({ rank: 2, memoryId: 'b', evolution: { signals: ['delivered'], conflicts: [], eventCount: 1 } }),
      ],
    }));
    expect(screen.getByText('actually reused')).toBeTruthy();
    expect(screen.getByText('later validated')).toBeTruthy();
    expect(screen.getByText('delivered only (exposure, not proof of reuse)')).toBeTruthy();
  });

  it('surfaces conflicts with an explicit refusal to choose a winner', () => {
    render(createElement(AgentContextPanel, {
      items: [item({ currentness: 'conflicted', evolution: { signals: ['contradicted'], conflicts: ['a later session disagrees'], eventCount: 2 } })],
    }));
    expect(screen.getByText('Conflicting historical knowledge')).toBeTruthy();
    expect(screen.getByText(/No side has been chosen/i)).toBeTruthy();
  });

  it('explains inclusion using real pipeline signals', () => {
    render(createElement(AgentContextPanel, {
      items: [item({ whyIncluded: [{ reason: 'semantic_match', detail: 'similarity 0.8200' }, { reason: 'project_match', detail: 'matched project' }] })],
    }));
    expect(screen.getByText('Why included')).toBeTruthy();
    expect(screen.getByText('semantic_match')).toBeTruthy();
    expect(screen.getByText('project_match')).toBeTruthy();
  });

  it('reports evolution unavailability honestly instead of implying no history', () => {
    render(createElement(AgentContextPanel, {
      items: [item({ evolution: { signals: [], conflicts: [], eventCount: 0, unavailable: true } })],
    }));
    expect(screen.getByText(/Unavailable — no history is claimed/i)).toBeTruthy();
  });

  it('always states the governance boundary and renders no HTML', () => {
    const { container } = render(createElement(AgentContextPanel, {
      items: [item({ content: '<script>window.__pwned=true</script>' })],
      delivered: 'MEMORY ATLAS CONTEXT\n---\nUSER REQUEST:\n<image src=x onerror=alert(1)>',
    }));
    expect(screen.getAllByText(/grants no authority to create/i).length).toBeGreaterThan(0);
    expect(container.querySelector('script')).toBeNull();
    expect((window as unknown as { __pwned?: boolean }).__pwned).toBeUndefined();
    // The audit block is text, never interpreted markup.
    expect(screen.getByText(/USER REQUEST:/)).toBeTruthy();
  });

  it('handles an empty selection honestly', () => {
    render(createElement(AgentContextPanel, { items: [] }));
    expect(screen.getByText(/No knowledge was selected/i)).toBeTruthy();
  });
});
