import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { personalApi, PersonalApiError } from './api';
import { ProposalsView } from './ProposalsView';
import type { AgentProposalListEnvelope, ProposalView } from './types';

let activeClient: QueryClient | null = null;

function renderInbox(onOpenMemory?: (id: string) => void) {
  activeClient = new QueryClient({
    defaultOptions: {
      queries: { retry: false },
      mutations: { retry: false },
    },
  });
  return render(
    <QueryClientProvider client={activeClient}>
      <ProposalsView onOpenMemory={onOpenMemory} />
    </QueryClientProvider>,
  );
}

const READY_REPO = {
  status: 'ready' as const,
  repositoryId: 'repo-1',
  kind: 'user',
  schemaVersion: 2,
  storageLayout: 'v2',
  canProvision: false,
};

const SAMPLE_INBOX: AgentProposalListEnvelope = {
  pendingCount: 2,
  items: [
    {
      token: 'prop-1',
      integrationId: 'int-opencode-1',
      sourcePlatform: 'opencode',
      status: 'pending',
      projectId: 'atlas-core',
      title: 'Auto-init FTS5 during provisioning',
      summary: 'Provisioning installs FTS5 immediately.',
      content: 'Markdown stays canonical while FTS5 recovers in background.',
      knowledgeType: 'decision',
      importance: 'high',
      tags: ['source:opencode', 'fts5'],
      createdAt: '2026-12-28T00:00:00Z',
    },
    {
      token: 'prop-2',
      integrationId: 'int-grok-2',
      sourcePlatform: 'grok-build',
      status: 'pending',
      projectId: null,
      title: 'Serialize WSL Cargo builds',
      summary: 'Use CARGO_BUILD_JOBS=1 to avoid contention.',
      content: 'Run Cargo builds sequentially in WSL2.',
      knowledgeType: 'convention',
      importance: 'medium',
      tags: ['source:grok-build'],
      createdAt: '2026-12-28T01:00:00Z',
    },
  ],
};

const PREPARED_PROPOSAL: ProposalView = {
  token: 'human-prop-1',
  state: 'prepared',
  action: null,
  memory: 'mem-published-1',
  title: 'Edited FTS5 decision',
  summary: 'Human edited summary',
  content: 'Markdown stays canonical while FTS5 recovers in background.',
  knowledgeType: 'decision',
  importance: 'high',
  tags: ['source:opencode', 'fts5'],
  lifecycle: 'create',
  revision: 1,
  publishedRevision: null,
};

describe('ProposalsView (MA-DAILY-03)', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
    vi.spyOn(personalApi, 'repository').mockResolvedValue(READY_REPO);
  });

  afterEach(() => {
    cleanup();
    activeClient?.clear();
    activeClient = null;
  });

  it('shows pending count, source attribution, editable adoption, and publication confirmation', async () => {
    vi.spyOn(personalApi, 'agentProposals').mockResolvedValue(SAMPLE_INBOX);
    const adoptSpy = vi
      .spyOn(personalApi, 'adoptAgentProposal')
      .mockResolvedValue(PREPARED_PROPOSAL);
    vi.spyOn(personalApi, 'present').mockResolvedValue({
      token: 'human-prop-1',
      action: 'approve',
      presentation: 'Approve create rev 1',
      expires: Math.floor(Date.now() / 1000) + 300,
    });
    vi.spyOn(personalApi, 'decide').mockResolvedValue({
      token: 'human-prop-1',
      decision: 'approve',
      operation: 'op-123',
    });
    vi.spyOn(personalApi, 'publish').mockResolvedValue({
      memory: 'mem-published-1',
      revision: 1,
    });

    const onOpenMemory = vi.fn();
    renderInbox(onOpenMemory);

    await waitFor(() => {
      expect(screen.getByText('2 pending')).toBeTruthy();
    });
    expect(screen.getByText('int-opencode-1')).toBeTruthy();
    expect(screen.getAllByText('opencode').length).toBeGreaterThan(0);

    // Edit before adopting
    fireEvent.click(screen.getByRole('button', { name: 'Edit before adopting' }));
    const titleInput = screen.getByLabelText('Title') as HTMLInputElement;
    fireEvent.change(titleInput, { target: { value: 'Edited FTS5 decision' } });
    fireEvent.click(screen.getByRole('button', { name: 'Adopt edited draft & review' }));

    await waitFor(() => {
      expect(adoptSpy).toHaveBeenCalledWith(
        'prop-1',
        expect.objectContaining({ title: 'Edited FTS5 decision' }),
      );
    });

    // Approval dialog: Present -> Confirm approval -> Publish now
    await waitFor(() => {
      expect(screen.getByRole('dialog')).toBeTruthy();
    });
    fireEvent.click(screen.getByRole('button', { name: 'Approve…' }));
    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Confirm approval' })).toBeTruthy();
    });
    fireEvent.click(screen.getByRole('button', { name: 'Confirm approval' }));
    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Publish now' })).toBeTruthy();
    });
    fireEvent.click(screen.getByRole('button', { name: 'Publish now' }));

    await waitFor(() => {
      expect(screen.getByText(/Published approved memory/)).toBeTruthy();
    });
    fireEvent.click(screen.getByRole('button', { name: 'Open memory' }));
    expect(onOpenMemory).toHaveBeenCalledWith('mem-published-1');
  }, 15_000);

  it('rejects and discards a pending proposal and surfaces conflict errors cleanly', async () => {
    vi.spyOn(personalApi, 'agentProposals').mockResolvedValue(SAMPLE_INBOX);
    const discardSpy = vi
      .spyOn(personalApi, 'discardAgentProposal')
      .mockRejectedValueOnce(new PersonalApiError(409, 'conflict'))
      .mockResolvedValueOnce({ token: 'prop-1', status: 'discarded' });

    renderInbox();
    await waitFor(() => {
      expect(screen.getByText('2 pending')).toBeTruthy();
    });

    fireEvent.click(screen.getByRole('button', { name: 'Reject & discard' }));
    await waitFor(() => {
      expect(screen.getByRole('alert').textContent).toMatch(/changed since you loaded it/i);
    });

    fireEvent.click(screen.getByRole('button', { name: 'Reject & discard' }));
    await waitFor(() => {
      expect(discardSpy).toHaveBeenCalledTimes(2);
      expect(screen.getByText(/rejected and discarded/i)).toBeTruthy();
    });
  });
});
