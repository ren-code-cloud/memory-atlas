/** React Query bindings for the standalone personal API. */
import {
  useMutation,
  useQuery,
  useQueryClient,
  type UseMutationResult,
} from '@tanstack/react-query';
import { personalApi, PersonalApiError } from './api';
import type {
  AdoptAgentProposalRequest,
  ArchiveRequest,
  CreateRequest,
  EditRequest,
  GraphParams,
  ListParams,
  RestoreRequest,
  SearchRequest,
  UpsertProjectRequest,
} from './types';

/** Bounded retry for transient read failures. Mutations never retry. */
function retryTransient(failureCount: number, error: unknown): boolean {
  if (failureCount >= 3) return false;
  return (
    error instanceof PersonalApiError &&
    (error.kind === 'unavailable' || error.kind === 'network')
  );
}

const transient = {
  retry: retryTransient,
  retryDelay: (attempt: number) => Math.min(500 * 2 ** attempt, 4000),
};

export const personalKeys = {
  repository: ['personal', 'repository'] as const,
  index: ['personal', 'index'] as const,
  agentProposals: ['personal', 'agentProposals'] as const,
  projects: ['personal', 'projects'] as const,
  memories: (params: ListParams) => ['personal', 'memories', params] as const,
  memory: (id: string) => ['personal', 'memory', id] as const,
  history: (id: string, revision: number) =>
    ['personal', 'history', id, revision] as const,
  graph: (params: GraphParams) => ['personal', 'graph', params] as const,
  search: (request: SearchRequest) => ['personal', 'search', request] as const,
};

export function useRepositoryQuery() {
  return useQuery({
    queryKey: personalKeys.repository,
    queryFn: () => personalApi.repository(),
    ...transient,
  });
}

export function useProvisionRepository() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: () => personalApi.provisionRepository(),
    onSuccess: (view) => {
      queryClient.setQueryData(personalKeys.repository, view);
      void queryClient.invalidateQueries({ queryKey: ['personal'] });
    },
  });
}

export function useIndexQuery(enabled: boolean) {
  return useQuery({
    queryKey: personalKeys.index,
    queryFn: () => personalApi.index(),
    enabled,
    refetchInterval: (query) => {
      const report = query.state.data;
      if (!report) return false;
      const vectorActive =
        report.semanticAvailable &&
        report.vectorJobs !== null &&
        report.vectorJobs !== undefined &&
        (report.vectorJobs.pending > 0 || report.vectorJobs.running > 0);
      if (
        report.recovering ||
        report.readiness === 'recovering' ||
        !report.installed ||
        !report.integrity ||
        vectorActive
      ) {
        return 1500;
      }
      return false;
    },
    ...transient,
  });
}

export function useRebuildIndex() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: () => personalApi.rebuildIndex(),
    onSuccess: (report) => {
      queryClient.setQueryData(personalKeys.index, report);
      void queryClient.invalidateQueries({ queryKey: personalKeys.index });
      void queryClient.invalidateQueries({ queryKey: ['personal', 'search'] });
      void queryClient.invalidateQueries({ queryKey: ['personal', 'memories'] });
      void queryClient.invalidateQueries({ queryKey: ['personal', 'graph'] });
    },
  });
}

export function useMemoriesQuery(params: ListParams, enabled = true) {
  return useQuery({
    queryKey: personalKeys.memories(params),
    queryFn: () => personalApi.memories(params),
    enabled,
    ...transient,
  });
}

export function useGraphQuery(params: GraphParams, enabled = true) {
  return useQuery({
    queryKey: personalKeys.graph(params),
    queryFn: () => personalApi.graph(params),
    enabled,
    ...transient,
  });
}

export function useMemoryQuery(id: string | null) {
  return useQuery({
    queryKey: personalKeys.memory(id ?? ''),
    queryFn: () => personalApi.memory(id as string),
    enabled: id !== null,
    ...transient,
  });
}

export function useHistoryQuery(id: string | null, revision: number | null) {
  return useQuery({
    queryKey: personalKeys.history(id ?? '', revision ?? 0),
    queryFn: () => personalApi.history(id as string, revision as number),
    enabled: id !== null && revision !== null,
    ...transient,
  });
}

export function useSearchQuery(request: SearchRequest, enabled: boolean) {
  return useQuery({
    queryKey: personalKeys.search(request),
    queryFn: () => personalApi.search(request),
    enabled,
    ...transient,
  });
}

/** Invalidate every personal view after a committed change. */
function usePersonalInvalidation() {
  const queryClient = useQueryClient();
  return () => {
    void queryClient.invalidateQueries({ queryKey: ['personal'] });
  };
}

export function useCreateProposal(): UseMutationResult<
  Awaited<ReturnType<typeof personalApi.createMemory>>,
  Error,
  CreateRequest
> {
  const invalidate = usePersonalInvalidation();
  return useMutation({
    mutationFn: (body: CreateRequest) => personalApi.createMemory(body),
    onSuccess: invalidate,
  });
}

export function useEditProposal(memory: string) {
  const invalidate = usePersonalInvalidation();
  return useMutation({
    mutationFn: (body: EditRequest) => personalApi.editMemory(memory, body),
    onSuccess: invalidate,
  });
}

export function useArchiveProposal(memory: string) {
  const invalidate = usePersonalInvalidation();
  return useMutation({
    mutationFn: (body: ArchiveRequest) => personalApi.archiveMemory(memory, body),
    onSuccess: invalidate,
  });
}

export function useRestoreProposal(memory: string) {
  const invalidate = usePersonalInvalidation();
  return useMutation({
    mutationFn: (body: RestoreRequest) => personalApi.restoreMemory(memory, body),
    onSuccess: invalidate,
  });
}

export function usePresent() {
  return useMutation({
    mutationFn: ({ token, action }: { token: string; action: 'approve' | 'reject' }) =>
      personalApi.present(token, action),
  });
}

export function useDecide() {
  return useMutation({
    mutationFn: ({
      token,
      decision,
      key,
    }: {
      token: string;
      decision: 'approve' | 'reject';
      key: string;
    }) => personalApi.decide(token, decision, key),
  });
}

export function usePublish() {
  const invalidate = usePersonalInvalidation();
  return useMutation({
    mutationFn: (token: string) => personalApi.publish(token),
    onSuccess: invalidate,
  });
}

export function useResume() {
  const invalidate = usePersonalInvalidation();
  return useMutation({
    mutationFn: (operation: string) => personalApi.resume(operation),
    onSuccess: invalidate,
  });
}

/**
 * Prepares a restore proposal from one archived head. It reads the archived
 * head through the authorized history endpoint to obtain its integrity token,
 * then asks for a restore of an earlier revision. Nothing is written.
 */
export function useRestoreFromArchive() {
  const invalidate = usePersonalInvalidation();
  return useMutation({
    mutationFn: async ({
      id,
      head,
      restore,
    }: {
      id: string;
      head: number;
      restore: number;
    }) => {
      const detail = await personalApi.history(id, head);
      return personalApi.restoreMemory(id, {
        expectedIntegrity: detail.integrity,
        revision: restore,
      });
    },
    onSuccess: invalidate,
  });
}

export function useAgentProposalsQuery(enabled = true) {
  return useQuery({
    queryKey: personalKeys.agentProposals,
    queryFn: () => personalApi.agentProposals(),
    enabled,
    refetchInterval: enabled ? 15_000 : false,
    ...transient,
  });
}

export function useAdoptAgentProposal() {
  const invalidate = usePersonalInvalidation();
  return useMutation({
    mutationFn: ({
      token,
      edits,
    }: {
      token: string;
      edits?: AdoptAgentProposalRequest;
    }) => personalApi.adoptAgentProposal(token, edits),
    onSuccess: invalidate,
  });
}

export function useDiscardAgentProposal() {
  const invalidate = usePersonalInvalidation();
  return useMutation({
    mutationFn: (token: string) => personalApi.discardAgentProposal(token),
    onSuccess: invalidate,
  });
}

export function useProjectsQuery(enabled = true) {
  return useQuery({
    queryKey: personalKeys.projects,
    queryFn: () => personalApi.projects(),
    enabled,
    ...transient,
  });
}

export function useUpsertProject() {
  const invalidate = usePersonalInvalidation();
  return useMutation({
    mutationFn: (body: UpsertProjectRequest) => personalApi.upsertProject(body),
    onSuccess: invalidate,
  });
}

export function useBindProjectWorkspace() {
  const invalidate = usePersonalInvalidation();
  return useMutation({
    mutationFn: ({ projectId, workspacePath }: { projectId: string; workspacePath: string }) =>
      personalApi.bindProjectWorkspace(projectId, workspacePath),
    onSuccess: invalidate,
  });
}

export function useUnbindProjectWorkspace() {
  const invalidate = usePersonalInvalidation();
  return useMutation({
    mutationFn: ({ projectId, workspacePath }: { projectId: string; workspacePath: string }) =>
      personalApi.unbindProjectWorkspace(projectId, workspacePath),
    onSuccess: invalidate,
  });
}
