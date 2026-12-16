import { describe, expect, it } from 'vitest';
import { render, screen, within } from '@testing-library/react';
import { createElement } from 'react';
import { KnowledgeEvolutionPanel } from './KnowledgeEvolutionPanel';
import type { KnowledgeEvolutionResultView } from './evolutionApi';

const MEMORY_ID = '01a03cb1-0000-7000-8000-000000000001';
const ORIGIN = '01a03cb1-1111-7000-8000-000000000001';
const LATER = '01a03cb1-2222-7000-8000-000000000002';

function base(over: Partial<KnowledgeEvolutionResultView> = {}): KnowledgeEvolutionResultView {
  return {
    status: 'available',
    memoryId: MEMORY_ID,
    origin: {
      memoryId: MEMORY_ID,
      sessionId: ORIGIN,
      topicId: null,
      sourceRecordIds: ['rec-1', 'rec-2'],
      occurredAt: '2026-01-01T10:00:00.000Z',
      resolution: 'resolved',
      detail: 'origin resolved from Memory provenance',
    },
    events: [],
    rejected: [],
    analysis: { laterSessionsExamined: 3, candidatesAnalysed: 2, candidatesSkipped: 1, limit: 25 },
    meta: { provider: 'deterministic-only', promptVersion: 'deterministic-only', durationMs: 4 },
    ...over,
  };
}

function event(over: Partial<KnowledgeEvolutionResultView['events'][number]>) {
  return {
    evolutionId: 'evolution-1',
    eventType: 'introduced' as const,
    status: 'observed' as const,
    signal: 'governance' as const,
    sourceMemoryId: MEMORY_ID,
    originSessionId: ORIGIN,
    originTopicId: null,
    targetMemoryId: null,
    targetSessionId: ORIGIN,
    targetTopicId: null,
    observedAt: '2026-01-01T10:00:00.000Z',
    evidence: [],
    explanation: 'x',
    ...over,
  };
}

describe('KnowledgeEvolutionPanel', () => {
  it('renders the timeline with distinct epistemic badges', () => {
    const result = base({
      events: [
        event({ evolutionId: 'e1', eventType: 'introduced', status: 'observed' }),
        event({ evolutionId: 'e2', eventType: 'reused', status: 'observed', targetSessionId: LATER, observedAt: '2026-01-02T10:00:00.000Z' }),
        event({ evolutionId: 'e3', eventType: 'extended', status: 'inferred', targetSessionId: LATER }),
        event({ evolutionId: 'e4', eventType: 'contradicted', status: 'conflict', targetSessionId: LATER }),
      ],
    });
    render(createElement(KnowledgeEvolutionPanel, { evolution: result }));
    const panel = screen.getByLabelText('Knowledge evolution');
    expect(within(panel).getByText('Evolution timeline (4)')).toBeTruthy();
    expect(within(panel).getByText('Introduced')).toBeTruthy();
    expect(within(panel).getByText('Contradicted')).toBeTruthy();
    // observed / inferred / conflict are all visibly distinct labels
    expect(within(panel).getAllByText('observed').length).toBeGreaterThan(0);
    expect(within(panel).getAllByText('inferred').length).toBeGreaterThan(0);
    expect(within(panel).getAllByText('conflict').length).toBeGreaterThan(0);
  });

  it('warns that a conflict is not resolved automatically', () => {
    render(createElement(KnowledgeEvolutionPanel, {
      evolution: base({
        status: 'partial',
        events: [event({ evolutionId: 'e4', eventType: 'contradicted', status: 'conflict' })],
      }),
    }));
    expect(screen.getAllByText(/a human decision is required to change canonical state/i).length).toBeGreaterThan(0);
  });

  it('reports unknown origin honestly rather than approximating', () => {
    render(createElement(KnowledgeEvolutionPanel, {
      evolution: base({
        status: 'unavailable',
        events: [],
        reason: 'no-origin',
        origin: {
          memoryId: MEMORY_ID,
          sessionId: null,
          topicId: null,
          sourceRecordIds: [],
          occurredAt: null,
          resolution: 'unknown',
          detail: 'provenance spans multiple sessions; chronology is unknown',
        },
      }),
    }));
    expect(screen.getByText(/could not be resolved from its provenance/i)).toBeTruthy();
  });

  it('always states the governance boundary', () => {
    render(createElement(KnowledgeEvolutionPanel, {
      evolution: base({ events: [event({})] }),
    }));
    expect(screen.getAllByText(/does not create, approve, reject, merge, delete, supersede/i).length).toBeGreaterThan(0);
  });

  it('never executes HTML from the rendered evolution document', () => {
    const { container } = render(createElement(KnowledgeEvolutionPanel, {
      evolution: base({ events: [event({})] }),
      markdown: '# Knowledge Evolution\n\n<script>window.__pwned = true</script>\n\nnormal text',
    }));
    expect(container.querySelector('script')).toBeNull();
    expect((window as unknown as { __pwned?: boolean }).__pwned).toBeUndefined();
    expect(screen.getByText('normal text')).toBeTruthy();
  });
});
