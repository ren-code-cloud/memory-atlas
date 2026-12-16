/** Session archive transport and candidate/decision contracts. */
import { useQuery } from '@tanstack/react-query';
import { apiFetch } from '@/lib/apiBase';

export const archiveKeys = {
  all: ['archive'] as const,
  sessions: () => [...archiveKeys.all, 'sessions'] as const,
  sessionDetails: () => [...archiveKeys.all, 'session'] as const,
  session: (sessionId: string | null) => [...archiveKeys.all, 'session', sessionId ?? 'none'] as const,
  reconstruction: (sessionId: string | null) => [...archiveKeys.all, 'reconstruction', sessionId ?? 'none'] as const,
};

export interface SessionSummary {
  id: string;
  title: string;
  kind: string;
  originTool: string | null;
  understandingStatus: 'pending' | 'understood' | 'failed';
  projectId: string | null;
  startedAt: string;
  endedAt: string | null;
  recordCount: number;
}

export interface RawRecordView {
  id: string;
  sequence: number;
  kind: string;
  author: 'human' | 'agent' | 'system';
  content: string;
  occurredAt: string;
}

export interface SessionDetail {
  session: {
    id: string;
    title: string;
    kind: string;
    originTool: string | null;
    understandingStatus: 'pending' | 'understood' | 'failed';
    projectId: string | null;
    startedAt: string;
    endedAt: string | null;
    summary?: string | null;
  };
  records: RawRecordView[];
}

export interface ReconstructedEntry {
  recordId: string;
  sequence: number;
  occurredAt: string;
  layer: 'conversation' | 'technical' | 'system-note';
  speaker: 'User' | 'Agent' | 'Tool' | 'Atlas';
  content: string;
}

export interface ReconstructedConversation {
  sessionId: string;
  sessionTitle: string;
  startedAt: string;
  endedAt?: string;
  entries: ReconstructedEntry[];
  counts: { conversation: number; technical: number; systemNotes: number };
  conversationAvailable: boolean;
}

export function useSessionsQuery() {
  return useQuery({
    queryKey: archiveKeys.sessions(),
    queryFn: () => apiFetch<SessionSummary[]>('/api/sessions?limit=100'),
    staleTime: 15_000,
  });
}

/** Adds one user-fed note as source evidence, independently of a work task. */
export async function createFedNote(input: { title: string; content: string }): Promise<{
  session: SessionDetail['session'];
  records: RawRecordView[];
}> {
  const sessionId = crypto.randomUUID();
  const recordId = crypto.randomUUID();
  const timestamp = new Date().toISOString();
  return apiFetch<{ session: SessionDetail['session']; records: RawRecordView[] }>('/api/sessions', {
    method: 'POST',
    body: JSON.stringify({
      session: {
        id: sessionId,
        projectId: null,
        title: input.title.trim() || 'User-fed note',
        kind: 'manual_note',
        startedAt: timestamp,
        endedAt: timestamp,
        understandingStatus: 'pending',
        originTool: 'memory-atlas-feed',
      },
      records: [{
        id: recordId,
        sessionId,
        sequence: 0,
        kind: 'note',
        author: 'human',
        content: input.content.trim(),
        occurredAt: timestamp,
      }],
    }),
  });
}

export function useSessionQuery(sessionId: string | null) {
  return useQuery({
    queryKey: archiveKeys.session(sessionId),
    queryFn: () => {
      const detail = apiFetch<SessionDetail>(`/api/sessions/${sessionId as string}`);
      return detail;
    },
    enabled: sessionId !== null,
    staleTime: 60_000,
  });
}

export function useSessionReconstructionQuery(sessionId: string | null) {
  return useQuery({
    queryKey: archiveKeys.reconstruction(sessionId),
    queryFn: () => apiFetch<ReconstructedConversation>(`/api/sessions/${sessionId as string}/reconstruction`),
    enabled: sessionId !== null,
    staleTime: 60_000,
  });
}

export interface CandidateRejection {
  stage: 'schema' | 'domain' | 'provenance';
  rule: string;
  detail: string;
}

export interface MemorySourceRef {
  id: string;
  kind: string;
  role: string;
  sessionId?: string;
  recordId?: string;
  externalRef?: string;
}

/** Mirrors the canonical domain Memory (server-validated on approval). */
export interface MemoryProposal {
  id: string;
  type: string;
  scope: 'global' | 'project';
  projectId: string | null;
  featureIds: string[];
  title: string;
  content: string;
  summary: string;
  importance: string;
  confidence: number;
  status: string;
  origin: string;
  sources: MemorySourceRef[];
  tags: string[];
  createdAt: string;
  updatedAt: string;
  /** When the knowledge became effective. */
  knowledgeEffectiveAt?: string;
}

export interface TopicArtifactReference {
  topicId: string;
  artifactId: string;
  sourceRecordIds: string[];
  sourceFingerprint: string;
  documentHash: string;
  artifactVersion: number;
}

export interface MemoryCandidate {
  proposal: MemoryProposal | null;
  status: 'valid' | 'rejected';
  rejections: CandidateRejection[];
}

export interface ExtractionOutcome {
  sessionId: string;
  meta: { provider: string; model: string; promptVersion: string };
  candidates: MemoryCandidate[];
}

export const DOMAIN_MEMORY_TYPES = [
  'decision',
  'requirement',
  'constraint',
  'problem',
  'root_cause',
  'solution',
  'lesson',
  'technical_knowledge',
  'unresolved_work',
] as const;

export const IMPORTANCE_LEVELS = ['critical', 'high', 'medium', 'low'] as const;

/** Records understanding and requests transient extraction candidates. */
export async function extractForSession(sessionId: string, markUnderstood = true): Promise<ExtractionOutcome> {
  if (markUnderstood) {
    await apiFetch(`/api/sessions/${sessionId}/understanding`, {
      method: 'POST',
      body: JSON.stringify({ status: 'understood', summary: 'Reviewed and approved for extraction.' }),
    });
  }
  return apiFetch<ExtractionOutcome>(`/api/sessions/${sessionId}/extract`, { method: 'POST' });
}

/** Records a human decision; approval carries the proposal. */
export async function recordDecision(
  sessionId: string,
  input: {
    candidateId: string;
    decision: 'approved' | 'rejected' | 'deferred';
    note?: string;
    proposal?: MemoryProposal;
    artifact?: TopicArtifactReference;
  },
): Promise<{ decision: { id: string; decision: string; candidateId: string; memoryId?: string }; memory?: unknown }> {
  return apiFetch(`/api/sessions/${sessionId}/decisions`, {
    method: 'POST',
    body: JSON.stringify({ ...input, actor: 'human' }),
  });
}

export interface RelationshipRecordingInput {
  sourceMemoryId: string;
  targetMemoryId: string;
  type: string;
  why?: string;
  evidence?: string[];
  /** Advisory analysis confidence; the human assertion itself is the authority. */
  confidence?: number;
  /** Pre-composed audit note (composeRelationshipNote in topicReview.ts). */
  note?: string;
}

/**
 * Records a canonical relationship from an EXPLICIT human action (topic review).
 * Always posts origin='human' — AI analysis may propose but never record.
 * The server enforces UNIQUE(source, target, type): a re-submission surfaces
 * as a conflict and the UI reports it honestly without fabricating a second edge.
 */
export async function recordRelationship(
  input: RelationshipRecordingInput,
): Promise<{ id: string }> {
  return apiFetch<{ id: string }>('/api/relationships', {
    method: 'POST',
    body: JSON.stringify({
      id: crypto.randomUUID(),
      type: input.type,
      sourceMemoryId: input.sourceMemoryId,
      targetMemoryId: input.targetMemoryId,
      origin: 'human',
      confidence:
        typeof input.confidence === 'number' && Number.isFinite(input.confidence)
          ? Math.min(Math.max(input.confidence, 0), 0.95)
          : 0.9,
      createdAt: new Date().toISOString(),
      ...(input.note !== undefined ? { note: input.note } : {}),
    }),
  });
}
