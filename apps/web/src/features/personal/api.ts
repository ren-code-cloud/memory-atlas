/**
 * Same-origin typed client for the standalone personal REST API.
 *
 * It never holds a token. The browser session cookie authenticates, and every
 * state-changing request carries the CSRF proof read from the cookie at call
 * time, because a session refresh rotates it.
 */
import { CSRF_HEADER, currentCsrfToken } from '@/features/auth/api';
import type {
  AdoptAgentProposalRequest,
  AgentProposalDiscardResponse,
  AgentProposalListEnvelope,
  ArchiveRequest,
  CreateRequest,
  DecideResponse,
  EditRequest,
  GraphEnvelope,
  GraphParams,
  IndexReport,
  ListEnvelope,
  ListParams,
  MemoryDetail,
  PresentResponse,
  ProjectListEnvelope,
  ProjectView,
  ProposalView,
  RepositoryView,
  RestoreRequest,
  SavedResponse,
  SearchEnvelope,
  SearchRequest,
  UpsertProjectRequest,
} from './types';

export const PERSONAL_BASE = '/api/v1';

export type PersonalErrorKind =
  | 'network'
  | 'invalid_request'
  | 'unauthorized'
  | 'forbidden'
  | 'not_found'
  | 'conflict'
  | 'expired'
  | 'too_large'
  | 'unavailable'
  | 'server';

/** Typed failure from the personal API. It never carries a credential. */
export class PersonalApiError extends Error {
  readonly status: number;
  readonly code: string;

  constructor(status: number, code: string) {
    super(`personal request failed with ${status} ${code}`);
    this.name = 'PersonalApiError';
    this.status = status;
    this.code = code;
  }

  get kind(): PersonalErrorKind {
    if (this.status === 0) return 'network';
    if (this.status === 400) return 'invalid_request';
    if (this.status === 401) return 'unauthorized';
    if (this.status === 403) return 'forbidden';
    if (this.status === 404) return 'not_found';
    if (this.status === 410) return 'expired';
    if (this.status === 409) return 'conflict';
    if (this.status === 413) return 'too_large';
    if (this.status === 503) return 'unavailable';
    return 'server';
  }
}

/** User-facing copy for a personal API failure. */
export function describePersonalError(error: unknown): string {
  if (!(error instanceof PersonalApiError)) {
    return 'Something went wrong. Try again.';
  }
  switch (error.kind) {
    case 'network':
      return 'Cannot reach the Memory Atlas server. Check that it is running, then try again.';
    case 'invalid_request':
      return 'The request was rejected. Check the fields and try again.';
    case 'unauthorized':
      return 'Your session is no longer valid. Sign in again.';
    case 'forbidden':
      return 'Your session is not allowed to do that. It may have expired or refreshed. Sign in again or prepare a new proposal.';
    case 'not_found':
      return 'The item was not found. It may have been archived, or the proposal token expired or was invalidated by a session refresh.';
    case 'conflict':
      return 'The item changed since you loaded it, or the request was already used. Reload and try again.';
    case 'expired':
      return 'The approval challenge expired. Prepare the change again.';
    case 'too_large':
      return 'The request is too large. Shorten the content.';
    case 'unavailable':
      return 'The personal service is temporarily unavailable. Try again shortly.';
    case 'server':
      return 'The server returned an unexpected error. Try again.';
  }
}

interface RequestOptions {
  csrf?: boolean;
}

/**
 * Bounded client concurrency, matching the runtime's two password workers.
 * Excess parallel calls queue in the browser instead of being rejected with a
 * transient 503. Other clients can still cause overload; the UI retries reads.
 */
const MAX_CONCURRENT_REQUESTS = 2;
let activeRequests = 0;
const waitingRequests: Array<() => void> = [];

async function acquireRequestSlot(): Promise<void> {
  if (activeRequests < MAX_CONCURRENT_REQUESTS) {
    activeRequests += 1;
    return;
  }
  await new Promise<void>((resolve) => waitingRequests.push(resolve));
}

function releaseRequestSlot(): void {
  const next = waitingRequests.shift();
  if (next) {
    // Hand the slot over directly so no third caller can slip in between.
    next();
  } else {
    activeRequests -= 1;
  }
}

async function request<T>(
  path: string,
  init: RequestInit = {},
  options: RequestOptions = {},
): Promise<T> {
  await acquireRequestSlot();
  try {
    const headers = new Headers(init.headers);
    if (init.body !== undefined) {
      headers.set('content-type', 'application/json');
    }
    if (options.csrf) {
      const proof = currentCsrfToken();
      if (proof !== null) headers.set(CSRF_HEADER, proof);
    }
    let response: Response;
    try {
      response = await fetch(`${PERSONAL_BASE}${path}`, {
        ...init,
        headers,
        credentials: 'same-origin',
      });
    } catch {
      throw new PersonalApiError(0, 'network');
    }
    if (!response.ok) {
      const body = (await response.json().catch(() => null)) as { error?: unknown } | null;
      const code = typeof body?.error === 'string' ? body.error : 'unknown';
      throw new PersonalApiError(response.status, code);
    }
    if (response.status === 204) {
      return undefined as T;
    }
    return (await response.json()) as T;
  } finally {
    releaseRequestSlot();
  }
}

function query(params: Record<string, string | number | null | undefined>): string {
  const search = new URLSearchParams();
  for (const [key, value] of Object.entries(params)) {
    if (value === null || value === undefined || value === '') continue;
    search.set(key, String(value));
  }
  const text = search.toString();
  return text.length === 0 ? '' : `?${text}`;
}

/** One method per documented MVP-02B route. */
export const personalApi = {
  repository(): Promise<RepositoryView> {
    return request('/repository');
  },

  provisionRepository(): Promise<RepositoryView> {
    return request('/repository/provision', { method: 'POST' }, { csrf: true });
  },

  memories(params: ListParams = {}): Promise<ListEnvelope> {
    return request(`/memories${query({ ...params })}`);
  },

  memory(id: string): Promise<MemoryDetail> {
    return request(`/memories/${encodeURIComponent(id)}`);
  },

  history(id: string, revision: number): Promise<MemoryDetail> {
    return request(`/memories/${encodeURIComponent(id)}/history/${revision}`);
  },

  createMemory(body: CreateRequest): Promise<ProposalView> {
    return request(
      '/memories',
      { method: 'POST', body: JSON.stringify(body) },
      { csrf: true },
    );
  },

  editMemory(id: string, body: EditRequest): Promise<ProposalView> {
    return request(
      `/memories/${encodeURIComponent(id)}/edit`,
      { method: 'POST', body: JSON.stringify(body) },
      { csrf: true },
    );
  },

  archiveMemory(id: string, body: ArchiveRequest): Promise<ProposalView> {
    return request(
      `/memories/${encodeURIComponent(id)}/archive`,
      { method: 'POST', body: JSON.stringify(body) },
      { csrf: true },
    );
  },

  restoreMemory(id: string, body: RestoreRequest): Promise<ProposalView> {
    return request(
      `/memories/${encodeURIComponent(id)}/restore`,
      { method: 'POST', body: JSON.stringify(body) },
      { csrf: true },
    );
  },

  proposal(token: string): Promise<ProposalView> {
    return request(`/proposals/${encodeURIComponent(token)}`);
  },

  present(token: string, action: 'approve' | 'reject'): Promise<PresentResponse> {
    return request(
      `/proposals/${encodeURIComponent(token)}/present`,
      { method: 'POST', body: JSON.stringify({ action }) },
      { csrf: true },
    );
  },

  decide(token: string, decision: 'approve' | 'reject', key: string): Promise<DecideResponse> {
    return request(
      `/proposals/${encodeURIComponent(token)}/decide`,
      {
        method: 'POST',
        body: JSON.stringify({ decision }),
        headers: { 'idempotency-key': key },
      },
      { csrf: true },
    );
  },

  publish(token: string): Promise<SavedResponse> {
    return request(
      `/proposals/${encodeURIComponent(token)}/publish`,
      { method: 'POST' },
      { csrf: true },
    );
  },

  resume(operation: string): Promise<SavedResponse> {
    return request(
      `/operations/${encodeURIComponent(operation)}/resume`,
      { method: 'POST' },
      { csrf: true },
    );
  },

  search(body: SearchRequest): Promise<SearchEnvelope> {
    return request(
      '/memories/search',
      { method: 'POST', body: JSON.stringify(body) },
      { csrf: true },
    );
  },

  graph(params: GraphParams = {}): Promise<GraphEnvelope> {
    return request(
      `/graph${query({
        projectId: params.projectId,
        scope: params.scope,
        includeInferred:
          params.includeInferred === undefined ? undefined : String(params.includeInferred),
        relationshipOrigin: params.relationshipOrigin,
      })}`,
    );
  },

  index(): Promise<IndexReport> {
    return request('/index');
  },

  rebuildIndex(): Promise<IndexReport> {
    return request('/index/rebuild', { method: 'POST' }, { csrf: true });
  },

  agentProposals(): Promise<AgentProposalListEnvelope> {
    return request('/agent-proposals');
  },

  adoptAgentProposal(
    token: string,
    edits?: AdoptAgentProposalRequest,
  ): Promise<ProposalView> {
    const hasEdits = edits !== undefined && Object.keys(edits).length > 0;
    return request(
      `/agent-proposals/${encodeURIComponent(token)}/adopt`,
      hasEdits
        ? { method: 'POST', body: JSON.stringify(edits) }
        : { method: 'POST' },
      { csrf: true },
    );
  },

  discardAgentProposal(token: string): Promise<AgentProposalDiscardResponse> {
    return request(
      `/agent-proposals/${encodeURIComponent(token)}/discard`,
      { method: 'POST' },
      { csrf: true },
    );
  },

  projects(): Promise<ProjectListEnvelope> {
    return request('/projects');
  },

  upsertProject(body: UpsertProjectRequest): Promise<ProjectView> {
    return request(
      '/projects',
      { method: 'POST', body: JSON.stringify(body) },
      { csrf: true },
    );
  },

  bindProjectWorkspace(projectId: string, workspacePath: string): Promise<ProjectView> {
    return request(
      `/projects/${encodeURIComponent(projectId)}/workspaces`,
      { method: 'POST', body: JSON.stringify({ workspacePath }) },
      { csrf: true },
    );
  },

  unbindProjectWorkspace(projectId: string, workspacePath: string): Promise<ProjectView> {
    return request(
      `/projects/${encodeURIComponent(projectId)}/workspaces`,
      { method: 'DELETE', body: JSON.stringify({ workspacePath }) },
      { csrf: true },
    );
  },
};
