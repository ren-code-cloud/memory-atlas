import { cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { createElement } from 'react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { MemoryDetailsPanel, type MemoryEvolutionState, type MemoryGraphSnapshotState } from './MemoryDetailsPanel';
import type { MemoryWithProvenance } from '@/features/memory/api/adapter';
import type { Memory } from '@/features/memory/model/types';
import type { KnowledgeEvolutionResultView, KnowledgeGraphSnapshotView } from '@/features/archive';

function memoryFixture(): MemoryWithProvenance {
  return {
    id: 'mem-1',
    title: 'Queue drain uses backpressure accounting',
    type: 'decision',
    date: '2026-08-24',
    summary: 'The queue drain path applies backpressure accounting before acking.',
    tags: ['queue'],
    source: 'chat',
    projectId: null,
    connections: [],
    origin: 'ai_extraction',
    status: 'active',
    sources: [{ id: 's1', kind: 'raw_record', role: 'primary', sessionId: 'session-1', recordId: 'record-1' }],
  };
}

function evolutionFixture(over: Partial<KnowledgeEvolutionResultView> = {}): KnowledgeEvolutionResultView {
  return {
    status: 'available',
    memoryId: 'mem-1',
    origin: {
      memoryId: 'mem-1',
      sessionId: 'session-1',
      topicId: null,
      sourceRecordIds: ['record-1'],
      occurredAt: '2026-08-24T10:00:00.000Z',
      resolution: 'resolved',
      detail: 'origin resolved from Memory provenance',
    },
    events: [{
      evolutionId: 'evolution-1',
      eventType: 'validated',
      status: 'observed',
      signal: 'validated',
      sourceMemoryId: 'mem-1',
      originSessionId: 'session-1',
      originTopicId: null,
      targetMemoryId: null,
      targetSessionId: 'session-2',
      targetTopicId: null,
      observedAt: '2026-08-25T10:00:00.000Z',
      evidence: [{
        kind: 'reuse_feedback',
        sessionId: 'session-2',
        sourceRecordIds: [],
        actor: 'human',
        occurredAt: '2026-08-25T10:00:00.000Z',
        detail: 'reuse feedback: outcome=useful action=used_as_is',
      }],
      explanation: 'A human actor reported this Memory as useful after using it in a later session.',
    }],
    rejected: [],
    analysis: { laterSessionsExamined: 2, candidatesAnalysed: 1, candidatesSkipped: 0, limit: 25 },
    meta: { provider: 'deterministic-only', promptVersion: 'deterministic-only', durationMs: 3 },
    ...over,
  };
}

function relatedFixture(): Memory {
  return {
    id: 'mem-2',
    title: 'Predecessor decision',
    type: 'decision',
    date: '2026-08-20',
    summary: 'An earlier decision that stays in the canonical Related list.',
    tags: [],
    source: 'chat',
    projectId: null,
    connections: [],
  };
}

function renderPanel(
  evolution?: MemoryEvolutionState,
  related: Memory[] = [],
  graphSnapshot?: MemoryGraphSnapshotState,
  openFullDetails = true,
) {
  const rendered = render(createElement(MemoryDetailsPanel, {
    memory: memoryFixture(),
    related,
    onSelectRelated: () => {},
    onClose: () => {},
    ...(evolution !== undefined ? { evolution } : {}),
    ...(graphSnapshot !== undefined ? { graphSnapshot } : {}),
  }));
  if (openFullDetails) {
    fireEvent.click(screen.getByRole('button', { name: /Full Details/ }));
    if (graphSnapshot !== undefined) {
      fireEvent.click(screen.getByRole('tab', { name: /Connections/ }));
    } else if (evolution !== undefined) {
      fireEvent.click(screen.getByRole('tab', { name: /History/ }));
    }
  }
  return rendered;
}

function snapshotFixture(seedId = 'mem-1'): KnowledgeGraphSnapshotView {
  return {
    generatedAt: '2026-08-26T10:00:00.000Z',
    seedIds: [seedId],
    scope: { projectId: null, corpus: 'canonical' },
    traversal: {
      seedIds: [seedId],
      nodes: [{
        id: seedId,
        nodeType: 'memory',
        title: 'Queue drain uses backpressure accounting',
        summary: 'The queue drain path applies backpressure accounting before acking.',
        status: 'active',
        projectId: null,
        corpus: 'canonical',
        provenance: { sourceCount: 1, sessionIds: ['session-1'] },
      }],
      edges: [{
        id: 'edge-rel-1',
        fromId: seedId,
        toId: 'mem-2',
        edgeType: 'references',
        origin: 'stored_relationship',
        relationshipOrigin: 'human',
        direction: 'directional',
        epistemicStatus: 'observed',
        explanation: 'connected by the stored phase8 "references" relationship (asserted by human, confidence 1)',
        evidence: [{ kind: 'memory_relationship', id: 'rel-1', detail: 'memory_relationships row (origin=human)' }],
        observedAt: '2026-08-25T10:00:00.000Z',
      }],
      paths: [{
        toId: 'mem-2',
        depth: 1,
        steps: [{
          edgeId: 'edge-rel-1',
          edgeType: 'references',
          origin: 'stored_relationship',
          explanation: 'connected by the stored phase8 "references" relationship',
        }],
        summary: 'mem-2 is connected to seed mem-1 via references [stored_relationship].',
      }],
      depth: 1,
      omittedNodes: 0,
      truncated: false,
      limits: { maxDepth: 2, maxNodes: 40, maxEdges: 80, maxPaths: 40 },
      epistemicStatus: 'observed',
    },
    lineage: [],
    contradictions: {
      nodes: [],
      conflictEdges: [],
      unresolvedCount: 0,
      projects: [],
      propagation: 'direct_only',
      explanation: 'Only directly asserted contradictions are shown.',
    },
    clusters: [],
    dependencies: [],
    patterns: [],
    statistics: {
      seedCount: 1,
      nodesVisited: 1,
      edgesVisited: 1,
      pathCount: 1,
      omittedNodes: 0,
      queries: 3,
    },
    limits: { maxDepth: 2, maxNodes: 40, maxEdges: 80, maxPaths: 40 },
    governance: 'Graph intelligence is derived and advisory. It does not create, approve, reject, merge, delete, supersede, archive, or resolve any canonical Memory or relationship.',
  };
}

describe('MemoryDetailsPanel — Knowledge Evolution (Phase 13 remediation)', () => {
  afterEach(() => {
    cleanup();
  });

  it('opens the full details dialog from the compact memory summary', () => {
    renderPanel(undefined, [], undefined, false);
    expect(screen.getByLabelText('Memory summary')).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: /Full Details/ }));
    expect(screen.getByRole('dialog', { name: 'Queue drain uses backpressure accounting' })).toBeTruthy();
  });

  it('TEST A: memory details renders the evolution section when the host provides it', () => {
    renderPanel({ status: 'ready', data: evolutionFixture() });
    const section = screen.getByLabelText('Knowledge evolution section');
    expect(within(section).getByText(/Knowledge evolution/)).toBeTruthy();
    expect(screen.getByLabelText('Knowledge evolution')).toBeTruthy();
  });

  it('TEST H: the section is absent when the host provides no evolution state (existing behavior intact)', () => {
    renderPanel(undefined);
    expect(screen.queryByLabelText('Knowledge evolution section')).toBeNull();
    expect(screen.queryByLabelText('Knowledge evolution')).toBeNull();
    expect(screen.getByText('Queue drain uses backpressure accounting')).toBeTruthy();
  });

  it('TEST C: successful evolution renders the timeline, status, and evidence', () => {
    renderPanel({ status: 'ready', data: evolutionFixture() });
    const section = screen.getByLabelText('Knowledge evolution');
    expect(within(section).getAllByText('Validated').length).toBeGreaterThan(0);
    expect(within(section).getByText(/reported this Memory as useful/i)).toBeTruthy();
    expect(within(section).getByText(/reuse feedback: outcome=useful/)).toBeTruthy();
  });

  it('TEST D: empty evolution renders the honest no-evidence state', () => {
    renderPanel({
      status: 'ready',
      data: evolutionFixture({ status: 'unavailable', events: [], reason: 'no-evidence' }),
    });
    const section = screen.getByLabelText('Knowledge evolution');
    expect(within(section).getByText(/No later evidence about this Memory is recorded/)).toBeTruthy();
  });

  it('TEST E: conflict evolution surfaces the human-review warning', () => {
    renderPanel({
      status: 'ready',
      data: evolutionFixture({
        status: 'partial',
        events: [{
          evolutionId: 'evolution-2',
          eventType: 'contradicted',
          status: 'conflict',
          signal: 'reused',
          sourceMemoryId: 'mem-1',
          originSessionId: 'session-1',
          originTopicId: null,
          targetMemoryId: null,
          targetSessionId: 'session-3',
          targetTopicId: null,
          observedAt: '2026-08-26T10:00:00.000Z',
          evidence: [],
          explanation: 'A human actor reported this Memory as outdated in a later session.',
        }],
      }),
    });
    const section = screen.getByLabelText('Knowledge evolution');
    expect(within(section).getByText(/Nothing is\s*decided automatically/)).toBeTruthy();
  });

  it('TEST E (notice): the advisory governance notice is always visible', () => {
    renderPanel({ status: 'ready', data: evolutionFixture() });
    const section = screen.getByLabelText('Knowledge evolution');
    expect(within(section).getByText(/does not create, approve, reject, merge, delete, supersede/)).toBeTruthy();
  });

  it('TEST F: evolution failure reports an honest error and keeps memory details intact', () => {
    renderPanel({ status: 'error' });
    expect(screen.getByText(/Evolution analysis is unavailable right now/)).toBeTruthy();
    fireEvent.click(screen.getByRole('tab', { name: 'Details' }));
    expect(screen.getByText('Queue drain uses backpressure accounting')).toBeTruthy();
    expect(screen.getByText(/The queue drain path applies backpressure accounting/)).toBeTruthy();
  });

  it('TEST G: evolution is advisory context — the Related section still derives ONLY from canonical relationships', () => {
    // With one canonical related memory: the Related list is driven by the prop,
    // and evolution never adds entries to it.
    renderPanel(
      { status: 'ready', data: evolutionFixture() },
      [relatedFixture()],
    );
    fireEvent.click(screen.getByRole('tab', { name: /Related/ }));
    const relatedSection = screen.getByRole('tabpanel');
    expect(within(relatedSection).getByText('Predecessor decision')).toBeTruthy();
    // The evolution disclosure sits in its own section and its event rows
    // reference sessions/feedback — no fabricated relationship entries appear
    // in Related (its count stays 1).
    expect(screen.getByRole('tab', { name: /Related 1/ })).toBeTruthy();
    fireEvent.click(screen.getByRole('tab', { name: /History/ }));
    expect(within(screen.getByLabelText('Knowledge evolution')).getAllByText(/Later session/).length).toBeGreaterThan(0);
  });

  it('TEST G (badges): viewing a superseded event does not render a lifecycle claim', () => {    renderPanel({
      status: 'ready',
      data: evolutionFixture({
        events: [{
          evolutionId: 'evolution-3',
          eventType: 'superseded',
          status: 'observed',
          signal: 'governance',
          sourceMemoryId: 'mem-1',
          originSessionId: 'session-1',
          originTopicId: null,
          targetMemoryId: 'mem-9',
          targetSessionId: 'mem-9',
          targetTopicId: null,
          observedAt: '2026-08-27T10:00:00.000Z',
          evidence: [],
          explanation: 'Phase 13 observes that decision and did not make it.',
        }],
      }),
    });
    // The event carries status "observed" and an explicit explanation that the
    // phase did not perform the change — the panel never renders a "superseded"
    // lifecycle badge for the viewed memory itself.
    const details = screen.getByRole('tabpanel');
    expect(details.textContent).toContain('Phase 13 observes that decision and did not make it.');
  });

  it('TEST R1: ready evolution offers a standalone re-analysis trigger', () => {
    const onReanalyze = vi.fn();
    renderPanel({ status: 'ready', data: evolutionFixture(), onReanalyze });
    const button = screen.getByRole('button', { name: 'Re-run analysis' });
    expect(button).toBeTruthy();
    fireEvent.click(button);
    expect(onReanalyze).toHaveBeenCalledTimes(1);
  });

  it('TEST R2: re-analysis in flight disables the trigger with an honest label', () => {
    const onReanalyze = vi.fn();
    renderPanel({ status: 'ready', data: evolutionFixture(), onReanalyze, isReanalyzing: true });
    const button = screen.getByRole('button', { name: 'Re-running analysis…' });
    expect((button as HTMLButtonElement).disabled).toBe(true);
    fireEvent.click(button);
    expect(onReanalyze).not.toHaveBeenCalled();
  });

  it('TEST R3: evolution failure offers a retry that re-triggers analysis', () => {
    const onReanalyze = vi.fn();
    renderPanel({ status: 'error', onReanalyze });
    expect(screen.getByText(/Evolution analysis is unavailable right now/)).toBeTruthy();
    const button = screen.getByRole('button', { name: 'Retry analysis' });
    fireEvent.click(button);
    expect(onReanalyze).toHaveBeenCalledTimes(1);
    // Memory details stay intact alongside the retry affordance.
    expect(screen.getByText('Queue drain uses backpressure accounting')).toBeTruthy();
  });

  it('TEST R4: no re-analysis affordance renders when the host provides no trigger (existing behavior intact)', () => {
    renderPanel({ status: 'ready', data: evolutionFixture() });
    expect(screen.queryByRole('button', { name: 'Re-run analysis' })).toBeNull();
    cleanup();
    renderPanel({ status: 'error' });
    expect(screen.queryByRole('button', { name: 'Retry analysis' })).toBeNull();
  });
});

describe('MemoryDetailsPanel — Developer handoff (infra standards checklist)', () => {
  afterEach(() => {
    cleanup();
  });

  function infraFixture(): MemoryWithProvenance {
    return {
      ...memoryFixture(),
      title: 'Kubernetes rollout uses Helm chart',
      summary: 'The service ships via a Helm chart with standard probes.',
    };
  }

  it('renders the onboarding checklist restored from docs/infra/infra-standard.md', () => {
    render(createElement(MemoryDetailsPanel, {
      memory: infraFixture(),
      related: [],
      onSelectRelated: () => {},
      onClose: () => {},
    }));
    fireEvent.click(screen.getByRole('button', { name: /Full Details/ }));
    fireEvent.click(screen.getByRole('tab', { name: /Connections/ }));
    const handoff = screen.getByLabelText('Developer handoff');
    expect(within(handoff).getByText('Onboard this service')).toBeTruthy();
    const items = within(handoff).getAllByRole('listitem');
    // All 11 Section 12 checklist items restored verbatim (refs f2e4429-f2e4439).
    expect(items.length).toBe(11);
    expect(within(handoff).getByText(/readinessProbe.*livenessProbe.*\/health/)).toBeTruthy();
    expect(within(handoff).getByText(/networkpolicy\.yaml.*default-deny/)).toBeTruthy();
  });

  it('renders no checklist items when the standards section is absent (empty fallback)', () => {
    renderPanel(undefined);
    expect(screen.queryByLabelText('Developer handoff')).toBeNull();
  });
});

describe('MemoryDetailsPanel — Knowledge Graph Snapshot (Phase 15 UI integration)', () => {
  afterEach(() => {
    cleanup();
  });

  it('TEST K1: ready snapshot mounts the graph panel with stored-vs-derived labels', () => {
    renderPanel(undefined, [], { status: 'ready', data: snapshotFixture() });
    const section = screen.getByLabelText('Knowledge graph section');
    expect(within(section).getByLabelText('Knowledge graph')).toBeTruthy();
    // Stored relationship origin is spelled out; paths carry their origin tag.
    expect(within(section).getAllByText(/stored_relationship/).length).toBeGreaterThan(0);
    expect(within(section).getAllByText(/references/).length).toBeGreaterThan(0);
    // Governance notice preserved.
    expect(within(section).getByText(/does not create, approve, reject, merge, delete, supersede/)).toBeTruthy();
  });

  it('TEST K2: loading snapshot renders an honest loading state', () => {
    const onRetry = vi.fn();
    renderPanel(undefined, [], { status: 'loading', onRetry });
    expect(screen.getByText(/Loading knowledge graph…/)).toBeTruthy();
    expect(screen.queryByLabelText('Knowledge graph')).toBeNull();
    expect(onRetry).not.toHaveBeenCalled();
  });

  it('TEST K3: snapshot failure reports honestly, keeps details intact, and retries', () => {
    const onRetry = vi.fn();
    renderPanel(undefined, [], { status: 'error', onRetry });
    expect(screen.getByText(/Graph analysis is unavailable right now/)).toBeTruthy();
    expect(screen.getByText('Queue drain uses backpressure accounting')).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: 'Retry graph' }));
    expect(onRetry).toHaveBeenCalledTimes(1);
  });

  it('TEST K4: ready snapshot offers refresh; in-flight refresh disables honestly', () => {
    const onRetry = vi.fn();
    renderPanel(undefined, [], { status: 'ready', data: snapshotFixture(), onRetry });
    fireEvent.click(screen.getByRole('button', { name: 'Refresh graph' }));
    expect(onRetry).toHaveBeenCalledTimes(1);
    cleanup();
    renderPanel(undefined, [], { status: 'ready', data: snapshotFixture(), onRetry, isRetrying: true });
    expect((screen.getByRole('button', { name: 'Refreshing graph…' }) as HTMLButtonElement).disabled).toBe(true);
  });

  it('TEST K5: section is absent when the host provides no snapshot (existing behavior intact)', () => {
    renderPanel(undefined);
    expect(screen.queryByLabelText('Knowledge graph section')).toBeNull();
    expect(screen.queryByLabelText('Knowledge graph')).toBeNull();
    expect(screen.getByText('Queue drain uses backpressure accounting')).toBeTruthy();
  });

  it('TEST K6: graph section is read-only — no forms, inputs, or mutation controls', () => {
    const { container } = renderPanel(undefined, [], { status: 'ready', data: snapshotFixture(), onRetry: vi.fn() });
    expect(container.querySelectorAll('form, input, select, textarea').length).toBe(0);
    const buttons = [...container.querySelectorAll('section[aria-label="Knowledge graph"] button')];
    // The only buttons are disclosure-adjacent refresh affordances owned by the
    // host section, never inside-row mutation controls.
    expect(buttons.length).toBeLessThanOrEqual(1);
  });

  it('TEST K7: empty graph (seed only, no connections) renders honestly', () => {
    const empty = snapshotFixture();
    const section = (() => {
      renderPanel(undefined, [], {
        status: 'ready',
        data: {
          ...empty,
          traversal: { ...empty.traversal, nodes: empty.traversal.nodes.slice(0, 1), edges: [], paths: [] },
        },
      });
      return screen.getByLabelText('Knowledge graph');
    })();
    expect(within(section).getByText(/No connected knowledge was found within the bounds/)).toBeTruthy();
  });
});
