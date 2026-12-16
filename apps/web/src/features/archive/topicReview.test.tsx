import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { createElement } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { SessionUnderstanding } from './TopicReviewPanel';
import type { RawRecordView } from './api';
import type { SessionSynthesisView, TopicCandidateView, UnderstandSessionResult } from './topicApi';
import {
  composeTopicProposal,
  recordableRelationshipType,
  relationshipChangesLifecycle,
} from './topicReview';

const SESSION_ID = '01a03c9c-0000-7000-8000-000000000001';

function record(seq: number, author: RawRecordView['author'], content: string): RawRecordView {
  return {
    id: `r-${seq}`,
    sequence: seq,
    kind: 'message',
    author,
    content,
    occurredAt: `2026-08-24T22:${String(30 + seq).padStart(2, '0')}:00.000Z`,
  };
}

const transcript: RawRecordView[] = [
  record(4, 'human', 'set up the local mongo docker environment'),
  record(5, 'agent', 'docker compose configured with volumes'),
  record(6, 'human', 'integrate opencode capture next'),
  record(7, 'agent', 'plugin surface wired to the atlas api'),
];

function candidate(overrides: Partial<TopicCandidateView> = {}): TopicCandidateView {
  const claim = (claimId: string, statement: string, epistemicStatus: 'fact' | 'inference' | 'unknown' = 'fact') => ({
    claimId,
    statement,
    epistemicStatus,
    evidenceRecordIds: epistemicStatus === 'unknown' ? [] : ['r-4'],
  });
  return {
    id: 'topic-1',
    sessionId: SESSION_ID,
    title: 'MongoDB Docker setup',
    summary: 'Local MongoDB provisioned via docker compose for the project.',
    whyDiscussed: 'Local persistence was needed before integration work.',
    whyNeeded: 'Integration tests required a repeatable database.',
    whyImportant: 'Every future session reuses this environment.',
    document: '# MongoDB Docker setup\n\n## Context\n\nLocal persistence is required.\n\n## Evidence\n\nThe compose stack provisions MongoDB.',
    artifact: {
      artifactId: 'a'.repeat(64),
      topicId: 'b'.repeat(64),
      sessionId: SESSION_ID,
      title: 'MongoDB Docker setup',
      summary: 'Local MongoDB provisioned via docker compose for the project.',
      markdown: '# MongoDB Docker setup\n\n## Summary\n\nLocal persistence is required.',
      knowledge: {
        topicType: 'implementation',
        intent: claim('intent-1', 'Provision a repeatable local MongoDB environment.'),
        context: [claim('context-1', 'Integration tests require a repeatable local database.')],
        problem: claim('problem-1', 'Integration tests had no repeatable local database.'),
        rootCause: claim('rootcause-1', 'The project had no local MongoDB provisioning.', 'inference'),
        requirements: [claim('requirement-1', 'Docker compose must provision MongoDB with volumes.')],
        constraints: [claim('constraint-1', 'The environment must remain local and repeatable.')],
        investigation: [claim('investigation-1', 'The session compared local Docker configuration options.')],
        findings: [claim('finding-1', 'Docker compose with volumes provides the required local persistence.')],
        optionsConsidered: [{ optionId: 'option-1', description: 'Use docker compose volumes.', disposition: 'selected', rationale: 'Repeatable integration environment.', evidenceRecordIds: ['r-5'] }],
        decisions: [{ decisionId: 'decision-1', statement: 'Use docker compose for local MongoDB.', epistemicStatus: 'fact', rationale: 'Integration tests require a repeatable database.', evidenceRecordIds: ['r-5'] }],
        implementation: [claim('implementation-1', 'A compose stack with persistent volumes was configured.')],
        validation: [claim('validation-1', 'The compose configuration was verified in the session.')],
        outcomes: [{ outcomeId: 'outcome-1', statement: 'The local database environment is reusable.', state: 'completed', epistemicStatus: 'fact', evidenceRecordIds: ['r-5'] }],
        lessons: [],
        reusableKnowledge: [claim('reusable-1', 'Local integration work should reuse the compose environment.')],
        unresolved: [claim('unknown-1', 'Whether the environment works on another machine was not established.', 'unknown')],
      },
      knowledgeHash: 'e'.repeat(64),
      sourceRecordIds: ['r-4', 'r-5'],
      sources: [
        { recordId: 'r-4', sequence: 4, author: 'human', occurredAt: '2026-08-24T22:34:00.000Z' },
        { recordId: 'r-5', sequence: 5, author: 'agent', occurredAt: '2026-08-24T22:35:00.000Z' },
      ],
      sourceFingerprint: 'c'.repeat(64),
      documentHash: 'd'.repeat(64),
      coverage: { claimCount: 10, factCount: 9, inferenceCount: 0, unknownCount: 1, evidenceRecordCount: 2 },
      artifactVersion: 2,
      generator: { provider: 'mock-structural', model: 'mock-topic-knowledge-v2', promptVersion: 'phase11-topic-knowledge-v2' },
      createdAt: '2026-08-24T22:35:00.000Z',
      status: 'partial',
    },
    confidence: 0.85,
    supportingRecordIds: ['r-4', 'r-5'],
    sourceSequenceRange: { first: 4, last: 5 },
    firstSupportingRecordAt: '2026-08-24T22:34:00.000Z',
    lastSupportingRecordAt: '2026-08-24T22:35:00.000Z',
    status: 'valid',
    rejections: [],
    ...overrides,
  };
}

type Handler = (
  url: string,
) => Promise<{ ok: boolean; status: number; json: () => Promise<unknown> }>;

let handler: Handler;
const calls: Array<{ url: string; body?: string }> = [];

function jsonResponse(body: unknown, status = 200) {
  const text = JSON.stringify(body);
  return Promise.resolve({
    ok: status >= 200 && status < 300,
    status,
    json: () => Promise.resolve(body),
    // apiFetch reads .text() on failures to build its error message.
    text: () => Promise.resolve(text),
  });
}

function understandResult(over: Partial<UnderstandSessionResult> = {}) {
  return jsonResponse({
    status: 'success',
    topics: [candidate()],
    curatedRecordCount: 2,
    excludedRecordCount: 0,
    ...over,
  });
}

function sessionSynthesis(status: 'available' | 'partial' = 'available'): SessionSynthesisView {
  const topic = candidate().artifact!;
  const topicReference = {
    candidateId: 'topic-1',
    topicId: topic.topicId,
    artifactId: topic.artifactId,
    artifactVersion: topic.artifactVersion,
    title: topic.title,
    summary: topic.summary,
    sourceRecordIds: topic.sourceRecordIds,
    sourceFingerprint: topic.sourceFingerprint,
    documentHash: topic.documentHash,
    knowledgeHash: topic.knowledgeHash,
  };
  const evidence = [{ topicIds: [topic.topicId], sourceRecordIds: ['r-4'] }];
  const structure = {
    executiveSummary: 'The session established a reusable MongoDB environment.',
    sessionIntent: {
      category: 'implementation',
      statement: 'The session implemented a local persistence environment.',
      epistemicStatus: 'inference' as const,
    },
    context: { triggeringRequest: 'Local persistence setup' },
    topics: [topicReference],
    topicRelationships: [],
    majorFindings: [{ claimId: 'finding-1', statement: 'The environment is reusable.', epistemicStatus: 'fact' as const, evidence }],
    businessRules: [],
    decisions: [],
    problems: [],
    outcomes: [],
    dependencies: [],
    constraints: [],
    contradictions: [],
    openQuestions: [],
    validationEvidence: [],
    reusableKnowledge: [],
  };
  const coverage = {
    topicCount: 1,
    artifactCount: 1,
    includedCount: 1,
    missingCount: status === 'partial' ? 1 : 0,
    missingCandidateIds: [],
    omittedCount: 0,
    omittedCandidateIds: [],
  };
  return {
    status,
    coverage,
    artifact: {
      artifactId: 'session-artifact-1',
      sessionId: SESSION_ID,
      title: 'MongoDB setup session',
      structure,
      markdown: '# MongoDB setup session\n\n## Executive Summary\n\nThe environment is reusable.',
      status,
      coverage,
      provenance: {
        sessionId: SESSION_ID,
        contributingTopicIds: [topic.topicId],
        contributingArtifactIds: [topic.artifactId],
        sourceRecordIds: ['r-4'],
        topicArtifactVersions: [{ topicId: topic.topicId, artifactId: topic.artifactId, artifactVersion: 2, sourceFingerprint: topic.sourceFingerprint, documentHash: topic.documentHash, knowledgeHash: topic.knowledgeHash }],
        sourceFingerprint: 'a'.repeat(64),
        documentHash: 'b'.repeat(64),
      },
      artifactVersion: 2,
      generator: { provider: 'mock-session-synthesis', model: 'mock-v1', promptVersion: 'phase12-session-synthesis-v2' },
      createdAt: '2026-08-24T22:35:00.000Z',
      updatedAt: '2026-08-24T22:35:00.000Z',
    },
    meta: { provider: 'mock-session-synthesis', model: 'mock-v1', promptVersion: 'phase12-session-synthesis-v2', durationMs: 1 },
  };
}

function mount() {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(
    createElement(
      QueryClientProvider,
      { client },
      createElement(SessionUnderstanding, {
        sessionId: SESSION_ID,
        projectId: null,
        records: transcript,
      }),
    ),
  );
}

beforeEach(() => {
  calls.length = 0;
  vi.stubGlobal('fetch', vi.fn((url: string | URL | Request, init?: RequestInit) => {
    const entry = { url: String(url), body: typeof init?.body === 'string' ? init.body : undefined };
    calls.push(entry);
    return handler(String(url));
  }) as unknown as typeof fetch);
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

async function startUnderstanding(result?: () => Promise<{ ok: boolean; status: number; json: () => Promise<unknown> }>) {
  handler = result ?? (() => understandResult());
  mount();
  fireEvent.click(screen.getByRole('button', { name: 'Understand Session' }));
  await waitFor(() => expect(screen.getByText(/proposed topic/)).toBeTruthy());
}

describe('SessionUnderstanding', () => {
  it('invokes the existing /understand endpoint for the right session with an honest loading state and duplicate guard', async () => {
    let release: (() => void) | undefined;
    handler = () =>
      new Promise((resolve) => {
        release = () => resolve(understandResult());
      }) as unknown as ReturnType<typeof jsonResponse>;
    mount();
    fireEvent.click(screen.getByRole('button', { name: 'Understand Session' }));

    expect(await screen.findByText(/Analyzing the captured conversation/)).toBeTruthy();
    expect(screen.getByRole('button', { name: 'Understanding session...' }).hasAttribute('disabled')).toBe(true);
    fireEvent.click(screen.getByRole('button', { name: 'Understanding session...' }));

    await act(async () => {
      release?.();
    });
    await waitFor(() => expect(screen.getByText(/proposed topic/)).toBeTruthy());

    const understandCalls = calls.filter((call) => call.url.includes('/understand'));
    expect(understandCalls).toHaveLength(1);
    expect(understandCalls[0].url).toContain(SESSION_ID);
  });

  it('renders three independent review units for a three-topic session', async () => {
    await startUnderstanding(() =>
      understandResult({
        topics: [
          candidate(),
          candidate({ id: 'topic-2', title: 'Opencode integration' }),
          candidate({ id: 'topic-3', title: 'Retrieval design' }),
        ],
      }));
    for (const label of ['Topic 1', 'Topic 2', 'Topic 3']) {
      expect(screen.getByLabelText(label)).toBeTruthy();
    }
  });

  it('presents truthful provenance and never surfaces excluded metadata as evidence', async () => {
    await startUnderstanding();
    expect(screen.getByText(/Messages 4-5/)).toBeTruthy();
    fireEvent.click(screen.getByText(/View supporting conversation \(2\)/));
    expect(screen.getByText(/mongo docker environment/)).toBeTruthy();
    expect(document.body.textContent).not.toContain('[memory-atlas]');
  });

  it('renders structured topic knowledge with epistemic status and evidence behind progressive disclosure', async () => {
    await startUnderstanding();
    const topic = screen.getByLabelText('Topic 1');
    const summary = within(topic).getByText(/Reconstructed knowledge/);
    expect(summary).toBeTruthy();
    expect(within(topic).getByText(/2 evidence records/)).toBeTruthy();
    // Structured knowledge is available without expanding any disclosure.
    expect(within(topic).getByText('Business intent')).toBeTruthy();
    expect(within(topic).getByText('Root cause')).toBeTruthy();
    expect(within(topic).getByText('Decisions')).toBeTruthy();
    expect(within(topic).getByText('Outcomes')).toBeTruthy();
    expect(within(topic).getByText('Unresolved questions')).toBeTruthy();
    // fact / unknown are labelled honestly, and evidence is shown per claim.
    expect(within(topic).getAllByText('fact').length).toBeGreaterThan(0);
    expect(within(topic).getByText('unknown')).toBeTruthy();
    expect(within(topic).getAllByText(/evidence: r-4/).length).toBeGreaterThan(0);
    // Heavy detail stays collapsed until asked for.
    expect(within(topic).getByText('Human-readable document')).toBeTruthy();
    expect(within(topic).getByText(/Evidence manifest \(2\)/)).toBeTruthy();
    expect(within(topic).getByText('Artifact provenance')).toBeTruthy();
  });

  it('exposes generator provenance and the safe document preview without executing Markdown HTML', async () => {
    await startUnderstanding();
    const topic = screen.getByLabelText('Topic 1');
    fireEvent.click(within(topic).getByText('Artifact provenance'));
    expect(within(topic).getByText(/mock-structural\/mock-topic-knowledge-v2/)).toBeTruthy();
    fireEvent.click(within(topic).getByText('Human-readable document'));
    expect(within(topic).getByText('Local persistence is required.')).toBeTruthy();
    expect(document.body.querySelector('script')).toBeNull();
    expect(within(topic).getByText(/Status: partial/)).toBeTruthy();
  });

  it('renders session-level understanding before individual topic documents and preserves partial state', async () => {
    await startUnderstanding(() => understandResult({ sessionSynthesis: sessionSynthesis('partial') }));
    const panel = screen.getByLabelText('Session-level understanding');
    expect(within(panel).getByText(/Session understanding partial/)).toBeTruthy();
    expect(within(panel).getAllByText(/The environment is reusable/)).toHaveLength(2);
    expect(within(panel).getByText('Structured session findings')).toBeTruthy();
    expect(within(panel).getByText('Session provenance')).toBeTruthy();
    expect(calls.filter((call) => call.url.includes('/decisions') || call.url.endsWith('/api/memories'))).toHaveLength(0);
  });

  it('approves ONE topic through the governed decision path with composed provenance and effective date', async () => {
    const multi = understandResult({
      topics: [
        candidate(),
         candidate({
           id: 'topic-2',
           title: 'Opencode integration',
           supportingRecordIds: ['r-6', 'r-7'],
           sourceSequenceRange: { first: 6, last: 7 },
           firstSupportingRecordAt: '2026-08-24T22:36:00.000Z',
           artifact: { ...candidate().artifact!, sourceRecordIds: ['r-6', 'r-7'] },
         }),
        candidate({ id: 'topic-3', title: 'Retrieval design', supportingRecordIds: ['r-4'] }),
      ],
    });
    handler = (url) =>
      url.includes('/understand')
        ? multi
        : url.includes('/decisions')
          ? jsonResponse({
              decision: { id: 'decision-1', decision: 'approved', candidateId: 'topic-2', memoryId: 'memory-1' },
              memory: { id: 'memory-1' },
            }, 201)
          : jsonResponse({ id: 'memory-1' }, 201);
    mount();
    fireEvent.click(screen.getByRole('button', { name: 'Understand Session' }));

    await waitFor(() => expect(screen.getByLabelText('Topic 2')).toBeTruthy());
    const topicTwo = screen.getByLabelText('Topic 2');
    fireEvent.click(within(topicTwo).getByRole('button', { name: 'Approve as Memory' }));

    await waitFor(() =>
      expect(within(topicTwo).getByText(/approved as durable memory/)).toBeTruthy());
    // The approval crosses the governance boundary via the decision endpoint.
    const decisionPosts = calls.filter((call) => call.url.includes('/decisions'));
    expect(decisionPosts).toHaveLength(1);
    expect(calls.filter((call) => call.url.endsWith('/api/memories'))).toHaveLength(0);
    expect(decisionPosts[0].url).toContain(SESSION_ID);
    const payload = JSON.parse(decisionPosts[0].body ?? '{}');
    expect(payload.decision).toBe('approved');
    expect(payload.candidateId).toBe('topic-2');
    expect(payload.proposal.origin).toBe('ai_extraction');
    expect(payload.proposal.knowledgeEffectiveAt).toBe('2026-08-24T22:36:00.000Z');
    expect(payload.proposal.scope).toBe('global');
    expect(payload.proposal.sources.map((s: { recordId: string }) => s.recordId)).toEqual(['r-6', 'r-7']);
     expect(payload.proposal.sources.every((s: { sessionId: string }) => s.sessionId === SESSION_ID)).toBe(true);
     expect(payload.artifact.artifactId).toBe('a'.repeat(64));
     expect(payload.artifact.sourceRecordIds).toEqual(['r-6', 'r-7']);

     // partial approval: topics 1 and 3 remain independently reviewable
    expect(within(screen.getByLabelText('Topic 1')).getByRole('button', { name: 'Approve as Memory' })).toBeTruthy();
    expect(within(screen.getByLabelText('Topic 3')).getByRole('button', { name: 'Approve as Memory' })).toBeTruthy();

    // settled topic no longer offers an approval button (retry-safe UI)
    expect(within(topicTwo).queryByRole('button', { name: 'Approve as Memory' })).toBeNull();
  });

  it('rejecting one topic records the decision and leaves the others actionable with no canonical post', async () => {
    await startUnderstanding(() =>
      understandResult({
        topics: [candidate(), candidate({ id: 'topic-2', title: 'Opencode integration', supportingRecordIds: ['r-6'] })],
      }));
    fireEvent.click(within(screen.getByLabelText('Topic 1')).getByRole('button', { name: 'Reject' }));
    await waitFor(() =>
      expect(within(screen.getByLabelText('Topic 1')).getByText(/discarded/)).toBeTruthy());
    expect(within(screen.getByLabelText('Topic 2')).getByRole('button', { name: 'Approve as Memory' })).toBeTruthy();
    expect(calls.filter((call) => call.url.endsWith('/api/memories'))).toHaveLength(0);
    // Rejection is recorded as an explicit human decision.
    const decisionPosts = calls.filter((call) => call.url.includes('/decisions'));
    expect(decisionPosts).toHaveLength(1);
    const payload = JSON.parse(decisionPosts[0].body ?? '{}');
    expect(payload.decision).toBe('rejected');
    expect(payload.candidateId).toBe('topic-1');
    expect(payload.proposal).toBeUndefined();
  });

  it('defers one topic while keeping it available for a later decision', async () => {
    await startUnderstanding(() =>
      understandResult({
        topics: [candidate(), candidate({ id: 'topic-2', title: 'Opencode integration', supportingRecordIds: ['r-6'] })],
      }));
    fireEvent.click(within(screen.getByLabelText('Topic 1')).getByRole('button', { name: 'Defer' }));

    await waitFor(() =>
      expect(within(screen.getByLabelText('Topic 1')).getByText(/deferred/)).toBeTruthy());
    expect(within(screen.getByLabelText('Topic 1')).getByRole('button', { name: 'Approve as Memory' })).toBeTruthy();
    expect(within(screen.getByLabelText('Topic 2')).getByRole('button', { name: 'Approve as Memory' })).toBeTruthy();

    const decisionPosts = calls.filter((call) => call.url.includes('/decisions'));
    expect(decisionPosts).toHaveLength(1);
    const payload = JSON.parse(decisionPosts[0].body ?? '{}');
    expect(payload.decision).toBe('deferred');
    expect(payload.candidateId).toBe('topic-1');
    expect(payload.proposal).toBeUndefined();
  });

  it('does not show a decision as settled when recording fails', async () => {
    handler = (url) =>
      url.includes('/understand')
        ? understandResult()
        : jsonResponse({ error: 'unavailable', message: 'decision service unavailable' }, 503);
    mount();
    fireEvent.click(screen.getByRole('button', { name: 'Understand Session' }));
    await waitFor(() => expect(screen.getByLabelText('Topic 1')).toBeTruthy());
    fireEvent.click(within(screen.getByLabelText('Topic 1')).getByRole('button', { name: 'Reject' }));

    await waitFor(() =>
      expect(within(screen.getByLabelText('Topic 1')).getByRole('alert')).toBeTruthy());
    expect(within(screen.getByLabelText('Topic 1')).queryByText(/discarded/)).toBeNull();
    expect(within(screen.getByLabelText('Topic 1')).getByRole('button', { name: 'Approve as Memory' })).toBeTruthy();
  });

  it('surfaces an honest EMPTY state without implying the provider produced anything', async () => {
    handler = () => jsonResponse({ status: 'empty', reason: 'no-semantic-records', topics: [] });
    mount();
    fireEvent.click(screen.getByRole('button', { name: 'Understand Session' }));
    expect(await screen.findByText('Analysis completed - no topics found.')).toBeTruthy();
    expect(screen.queryByLabelText(/^Topic \d/)).toBeNull();
  });

  it('maps failure kinds honestly and only offers retry when retryable', async () => {
    handler = () =>
      jsonResponse({ status: 'failed', error: { kind: 'timeout', message: 'exceeded', retryable: true } });
    mount();
    fireEvent.click(screen.getByRole('button', { name: 'Understand Session' }));
    const alert = await screen.findByRole('alert');
    expect(alert.textContent).toContain('took too long');
    expect(screen.getByRole('button', { name: 'Try Again' })).toBeTruthy();
    cleanup();

    handler = () =>
      jsonResponse({ status: 'failed', error: { kind: 'budget_exceeded', message: 'too large', retryable: false } });
    mount();
    fireEvent.click(screen.getByRole('button', { name: 'Understand Session' }));
    expect(await screen.findByText(/exceeds the supported understanding budget/)).toBeTruthy();
    expect(screen.queryByRole('button', { name: 'Try Again' })).toBeNull();
  });

  it('preserves retry safety when a duplicate canonical id is reported', async () => {
    let decisionRequestCount = 0;
    handler = (url) => {
      if (url.includes('/understand')) return understandResult();
      decisionRequestCount += 1;
      return jsonResponse({ error: 'validation_failed', message: 'Memory "x" already exists' }, 400);
    };
    mount();
    fireEvent.click(screen.getByRole('button', { name: 'Understand Session' }));
    await waitFor(() => expect(screen.getByLabelText('Topic 1')).toBeTruthy());
    fireEvent.click(within(screen.getByLabelText('Topic 1')).getByRole('button', { name: 'Approve as Memory' }));
    await waitFor(() =>
      expect(within(screen.getByLabelText('Topic 1')).getByText(/Already stored earlier/)).toBeTruthy());
    expect(decisionRequestCount).toBe(1);
  });
});

describe('composeTopicProposal', () => {
  it('keeps the rich document editable and derives dates/scope/sources system-side', () => {
    let n = 0;
    const draft = composeTopicProposal(candidate(), { sessionId: SESSION_ID, projectId: null }, () => `gen-${++n}`);
    expect(draft.proposal.type).toBe('technical_knowledge');
    expect(draft.proposal.content).toBe(candidate().document);
    expect(draft.proposal.content).toContain('## Evidence');
    expect(draft.proposal.knowledgeEffectiveAt).toBe('2026-08-24T22:34:00.000Z');
    expect(draft.proposal.origin).toBe('ai_extraction');
    expect(draft.proposal.scope).toBe('global');
    expect(draft.proposal.sources.map((s) => s.recordId)).toEqual(['r-4', 'r-5']);
    expect(draft.proposal.sources.every((s) => s.sessionId === SESSION_ID && s.kind === 'raw_record')).toBe(true);
    expect(draft.proposal.id).not.toBe(draft.proposal.sources[0].id);
  });

  it('keeps WHY fields optional exactly as the provider returned them', () => {
    const draft = composeTopicProposal(
      candidate({ whyDiscussed: undefined, whyNeeded: undefined, whyImportant: undefined }),
      { sessionId: SESSION_ID, projectId: null },
      () => 'gen-x',
    );
    expect(draft.proposal.content).not.toContain('Why ');
    expect(draft.whyDiscussed).toBeUndefined();
  });

  it('records a human-approved canonical relationship from an AI suggestion after approval (origin=human)', async () => {
    const suggested = candidate({
      relationship: {
        candidateId: 'topic-1',
        why: 'The delivered mongo environment contradicts the earlier storage decision.',
        relationships: [
          {
            relatedMemoryId: '01a03cb1-9999-7000-8000-000000000009',
            relationship: 'contradicts' as const,
            why: 'Storage layers cannot both be authoritative.',
            evidence: ['r-4', 'r-5'],
            confidence: 0.8,
          },
          {
            relatedMemoryId: '01a03cb1-8888-7000-8000-000000000008',
            relationship: 'related' as const,
            why: 'Shares the same environment.',
            evidence: ['r-4'],
            confidence: 0.7,
          },
        ],
      },
    });
    handler = (url) =>
      url.includes('/understand')
        ? understandResult({ topics: [suggested] })
        : url.includes('/decisions')
          ? jsonResponse({
              decision: { id: 'decision-1', decision: 'approved', candidateId: 'topic-1', memoryId: 'memory-1' },
              memory: { id: 'memory-1' },
            }, 201)
          : jsonResponse({ id: 'rel-1' }, 201);
    mount();
    fireEvent.click(screen.getByRole('button', { name: 'Understand Session' }));
    await waitFor(() => expect(screen.getByLabelText('Topic 1')).toBeTruthy());
    const topic = screen.getByLabelText('Topic 1');

    // Before approval there is no canonical source memory — no record action.
    expect(within(topic).queryByRole('button', { name: 'Record contradicts' })).toBeNull();

    fireEvent.click(within(topic).getByRole('button', { name: 'Approve as Memory' }));
    await waitFor(() => expect(within(topic).getByText(/approved as durable memory/)).toBeTruthy());

    // The suggestion is now actionable: human sees evidence and decides.
    fireEvent.click(within(topic).getByRole('button', { name: 'Record contradicts' }));
    await waitFor(() =>
      expect(within(topic).getByText(/recorded as contradicts \(origin: human\)/)).toBeTruthy());

    const relationshipPosts = calls.filter((call) => call.url.endsWith('/api/relationships'));
    expect(relationshipPosts).toHaveLength(1);
    const payload = JSON.parse(relationshipPosts[0].body ?? '{}');
    expect(payload.origin).toBe('human');
    expect(payload.type).toBe('contradicts');
    expect(payload.sourceMemoryId).toBe('memory-1');
    expect(payload.targetMemoryId).toBe('01a03cb1-9999-7000-8000-000000000009');
    expect(payload.note).toContain('AI suggestion: contradicts');
    expect(payload.note).toContain('Storage layers cannot both be currently true.'.slice(0, 20));
    expect(payload.note).toContain('evidence: r-4; r-5');

    // The OTHER suggestion (related) is independently actionable; recorded card
    // state for one entry does not settle the other.
    expect(within(topic).getByRole('button', { name: 'Record related to' })).toBeTruthy();
  });

  it('dismissing a suggestion records NO canonical relationship', async () => {
    const suggested = candidate({
      relationship: {
        candidateId: 'topic-1',
        relationships: [{
          relatedMemoryId: '01a03cb1-9999-7000-8000-000000000009',
          relationship: 'contradicts' as const,
          evidence: ['r-4'],
          confidence: 0.8,
        }],
      },
    });
    handler = (url) =>
      url.includes('/understand')
        ? understandResult({ topics: [suggested] })
        : url.includes('/decisions')
          ? jsonResponse({
              decision: { id: 'decision-1', decision: 'approved', candidateId: 'topic-1', memoryId: 'memory-1' },
              memory: { id: 'memory-1' },
            }, 201)
          : jsonResponse({ id: 'rel-1' }, 201);
    mount();
    fireEvent.click(screen.getByRole('button', { name: 'Understand Session' }));
    await waitFor(() => expect(screen.getByLabelText('Topic 1')).toBeTruthy());
    const topic = screen.getByLabelText('Topic 1');
    fireEvent.click(within(topic).getByRole('button', { name: 'Approve as Memory' }));
    await waitFor(() => expect(within(topic).getByText(/approved as durable memory/)).toBeTruthy());

    fireEvent.click(within(topic).getByRole('button', { name: 'Dismiss' }));
    await waitFor(() =>
      expect(within(topic).getByText(/dismissed — no canonical relationship was created/)).toBeTruthy());
    expect(calls.filter((call) => call.url.endsWith('/api/relationships'))).toHaveLength(0);
  });

  it('reports a duplicate relationship honestly and never fabricates a second edge', async () => {
    const suggested = candidate({
      relationship: {
        candidateId: 'topic-1',
        relationships: [{
          relatedMemoryId: '01a03cb1-9999-7000-8000-000000000009',
          relationship: 'contradicts' as const,
          evidence: ['r-4'],
          confidence: 0.8,
        }],
      },
    });
    let relationshipPostCount = 0;
    handler = (url) =>
      url.includes('/understand')
        ? understandResult({ topics: [suggested] })
        : url.includes('/decisions')
          ? jsonResponse({
              decision: { id: 'decision-1', decision: 'approved', candidateId: 'topic-1', memoryId: 'memory-1' },
              memory: { id: 'memory-1' },
            }, 201)
          : (() => {
            relationshipPostCount += 1;
            return jsonResponse({ error: 'conflict', message: 'duplicate key' }, 409);
          })();
    mount();
    fireEvent.click(screen.getByRole('button', { name: 'Understand Session' }));
    await waitFor(() => expect(screen.getByLabelText('Topic 1')).toBeTruthy());
    const topic = screen.getByLabelText('Topic 1');
    fireEvent.click(within(topic).getByRole('button', { name: 'Approve as Memory' }));
    await waitFor(() => expect(within(topic).getByText(/approved as durable memory/)).toBeTruthy());

    fireEvent.click(within(topic).getByRole('button', { name: 'Record contradicts' }));
    await waitFor(() =>
      expect(within(topic).getByText(/already recorded earlier - no duplicate created/)).toBeTruthy());
    expect(relationshipPostCount).toBe(1);
  });

  it('duplicate warnings are never turned into relationship edges', async () => {
    const suggested = candidate({
      relationship: {
        candidateId: 'topic-1',
        relationships: [{
          relatedMemoryId: '01a03cb1-7777-7000-8000-000000000007',
          relationship: 'duplicate' as const,
          why: 'Substantially the same reusable knowledge.',
          evidence: ['r-4'],
          confidence: 0.9,
        }],
      },
    });
    handler = (url) =>
      url.includes('/understand')
        ? understandResult({ topics: [suggested] })
        : url.includes('/decisions')
          ? jsonResponse({
              decision: { id: 'decision-1', decision: 'approved', candidateId: 'topic-1', memoryId: 'memory-1' },
              memory: { id: 'memory-1' },
            }, 201)
          : jsonResponse({ id: 'rel-1' }, 201);
    mount();
    fireEvent.click(screen.getByRole('button', { name: 'Understand Session' }));
    await waitFor(() => expect(screen.getByLabelText('Topic 1')).toBeTruthy());
    const topic = screen.getByLabelText('Topic 1');
    fireEvent.click(within(topic).getByRole('button', { name: 'Approve as Memory' }));
    await waitFor(() => expect(within(topic).getByText(/approved as durable memory/)).toBeTruthy());

    expect(within(topic).getByText(/Suggested duplicate — governed by dedup/)).toBeTruthy();
    expect(within(topic).queryByRole('button', { name: /Record / })).toBeNull();
    expect(calls.filter((call) => call.url.endsWith('/api/relationships'))).toHaveLength(0);
  });

  describe('task-range understanding (Stage 3E handoff)', () => {
    function fillRange(first: string, last: string) {
      fireEvent.change(screen.getByLabelText(/Task range start/), { target: { value: first } });
      fireEvent.change(screen.getByLabelText(/Task range end/), { target: { value: last } });
    }

    function startTaskRange(result?: () => Promise<{ ok: boolean; status: number; json: () => Promise<unknown> }>) {
      handler = (url) =>
        url.includes('/understand-range')
          ? (result ?? (() => understandResult({
              topics: [candidate({ supportingRecordIds: ['r-4', 'r-5'] })],
              range: { seqFirst: 4, seqLastExclusive: 6, sessionRecordCount: 4 },
            })))()
          : jsonResponse({ error: 'unexpected' }, 404);
      mount();
      fillRange('4', '6');
      fireEvent.click(screen.getByRole('button', { name: 'Understand task range' }));
    }

    it('posts the exact slice bounds to /understand-range and renders the range echo', async () => {
      startTaskRange();
      await waitFor(() => expect(screen.getByText(/proposed topic/)).toBeTruthy());
      const rangeCalls = calls.filter((call) => call.url.includes('/understand-range'));
      expect(rangeCalls).toHaveLength(1);
      expect(rangeCalls[0].url).toContain(SESSION_ID);
      expect(JSON.parse(rangeCalls[0].body ?? '{}')).toEqual({ seqFirst: 4, seqLastExclusive: 6 });
      expect(calls.filter((call) => call.url.endsWith('/understand'))).toHaveLength(0);
      expect(screen.getByText(/Task range \[4, 6\) of 4 records/)).toBeTruthy();
    });

    it('rejects malformed bounds client-side without any fetch', async () => {
      handler = () => jsonResponse({ error: 'unexpected' }, 500);
      mount();
      for (const [first, last] of [['6', '6'], ['7', '5'], ['-1', '4'], ['a', '6'], ['', '4']] as Array<[string, string]>) {
        fillRange(first, last);
        fireEvent.click(screen.getByRole('button', { name: 'Understand task range' }));
        expect(await screen.findByText(/non-negative integers|must satisfy/)).toBeTruthy();
      }
      expect(calls.filter((call) => call.url.includes('/understand'))).toHaveLength(0);
    });

    it('rejects ranges beyond the finalized record count without fetching', async () => {
      handler = () => jsonResponse({ error: 'unexpected' }, 500);
      mount();
      fillRange('0', '99');
      fireEvent.click(screen.getByRole('button', { name: 'Understand task range' }));
      expect(await screen.findByRole('alert')).toBeTruthy();
      expect(calls.filter((call) => call.url.includes('/understand'))).toHaveLength(0);
    });

    it('approves a range-understood topic through the same governed decision path', async () => {
      handler = (url) =>
        url.includes('/understand-range')
          ? understandResult({
              topics: [candidate({ supportingRecordIds: ['r-4', 'r-5'] })],
              range: { seqFirst: 4, seqLastExclusive: 6, sessionRecordCount: 4 },
            })
          : url.includes('/decisions')
            ? jsonResponse({
                decision: { id: 'decision-1', decision: 'approved', candidateId: 'topic-1', memoryId: 'memory-1' },
                memory: { id: 'memory-1' },
              }, 201)
            : jsonResponse({ id: 'memory-1' }, 201);
      mount();
      fillRange('4', '6');
      fireEvent.click(screen.getByRole('button', { name: 'Understand task range' }));
      await waitFor(() => expect(screen.getByLabelText('Topic 1')).toBeTruthy());
      fireEvent.click(within(screen.getByLabelText('Topic 1')).getByRole('button', { name: 'Approve as Memory' }));
      await waitFor(() =>
        expect(within(screen.getByLabelText('Topic 1')).getByText(/approved as durable memory/)).toBeTruthy());
      const decisionPosts = calls.filter((call) => call.url.includes('/decisions'));
      expect(decisionPosts).toHaveLength(1);
      const payload = JSON.parse(decisionPosts[0].body ?? '{}');
      expect(payload.decision).toBe('approved');
      expect(payload.candidateId).toBe('topic-1');
      expect(payload.proposal.sources.map((s: { recordId: string }) => s.recordId)).toEqual(['r-4', 'r-5']);
    });

    it('leaves whole-session understanding untouched (no range side effects)', async () => {
      await startUnderstanding();
      expect(screen.queryByText(/Task range \[/)).toBeNull();
      expect(calls.filter((call) => call.url.includes('/understand-range'))).toHaveLength(0);
    });
  });

  it('maps Phase 8 suggestion kinds to canonical relationship types explicitly (no schema expansion)', () => {
    expect(recordableRelationshipType('related')).toBe('related_to');
    expect(recordableRelationshipType('extends')).toBe('references');
    expect(recordableRelationshipType('contradicts')).toBe('contradicts');
    expect(recordableRelationshipType('duplicate')).toBeNull();
    expect(recordableRelationshipType('new')).toBeNull();
    expect(recordableRelationshipType('reinforces')).toBeNull();
    expect(recordableRelationshipType('refines')).toBeNull();
    expect(recordableRelationshipType('contextualizes')).toBeNull();
    expect(relationshipChangesLifecycle('supersedes')).toBe(true);
    expect(relationshipChangesLifecycle('related_to')).toBe(false);
    expect(relationshipChangesLifecycle('references')).toBe(false);
    expect(relationshipChangesLifecycle('contradicts')).toBe(false);
  });
});
