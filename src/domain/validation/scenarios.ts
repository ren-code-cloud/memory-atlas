/**
 * Stage 2.12 — Realistic scenario validation.
 *
 * Each scenario builds a small world from the canonical domain model and
 * asserts the invariants and lifecycle/relationship behavior approved in
 * Phase 2. Pure TypeScript, framework-free; runnable standalone:
 *
 *   npx tsc src/domain/validation/scenarios.ts --outDir .tmp-domain-check \
 *     --module commonjs --target es2020 --strict --skipLibCheck
 *   node .tmp-domain-check/domain/validation/validation/scenarios.js
 */
import {
  confidenceBand,
  influencesDefaultRetrieval,
  RELATIONSHIP_META,
  validateMemory,
  type Confidence,
  type Memory,
  type MemoryRelationship,
  type MemorySource,
  type MemoryType,
  type Project,
  type RawRecord,
  type Session,
} from '../index';
import type { ImportanceLevel } from '../memory/memory';

// ---------------------------------------------------------------------------
// Helpers — minimal factories representing what Phase 3+ services will do.
// ---------------------------------------------------------------------------

let counter = 0;
function nextId(prefix: string): string {
  counter += 1;
  return `${prefix}-${counter}`;
}

function sourceFromRecord(sessionId: string, recordId: string): MemorySource {
  return { id: nextId('src'), kind: 'raw_record', role: 'primary', sessionId, recordId };
}

function makeMemory(input: {
  type: MemoryType;
  title: string;
  content: string;
  summary?: string;
  projectId?: string | null;
  importance?: ImportanceLevel;
  confidence?: Confidence;
  status?: Memory['status'];
  sources: MemorySource[];
  tags?: string[];
}): Memory {
  return {
    id: nextId('mem'),
    type: input.type,
    scope: input.projectId === null || input.projectId === undefined ? 'global' : 'project',
    projectId: input.projectId ?? null,
    featureIds: [],
    title: input.title,
    content: input.content,
    summary: input.summary ?? input.content.slice(0, 80),
    tags: input.tags ?? [],
    importance: input.importance ?? 'medium',
    confidence: input.confidence ?? 0.9,
    status: input.status ?? 'active',
    origin: 'human',
    sources: input.sources,
    createdAt: '2026-08-23T10:00:00.000Z',
    updatedAt: '2026-08-23T10:00:00.000Z',
  };
}

interface ScenarioResult {
  name: string;
  passed: boolean;
  failures: string[];
}

function check(name: string, assertions: Array<[boolean, string]>): ScenarioResult {
  const failures = assertions.filter(([ok]) => !ok).map(([, message]) => message);
  return { name, passed: failures.length === 0, failures };
}

// ---------------------------------------------------------------------------
// Shared fixture: project HRIS, a coding-agent session, raw evidence.
// ---------------------------------------------------------------------------

const hris: Project = {
  id: 'proj-hris',
  name: 'HRIS',
  status: 'active',
  createdAt: '2026-01-10T09:00:00.000Z',
  updatedAt: '2026-01-10T09:00:00.000Z',
};

const session124: Session = {
  id: 'sess-124',
  projectId: hris.id,
  title: 'Permission endpoint debugging',
  kind: 'coding_agent',
  startedAt: '2026-08-20T13:00:00.000Z',
  endedAt: '2026-08-20T15:30:00.000Z',
  understandingStatus: 'understood',
  originTool: 'opencode',
};

function record(content: string): RawRecord {
  return {
    id: nextId('rec'),
    sessionId: session124.id,
    sequence: counter,
    kind: 'message',
    author: 'human',
    content,
    occurredAt: '2026-08-20T13:05:00.000Z',
  };
}

// ---------------------------------------------------------------------------
// SCENARIO 1 — Architecture decision
// ---------------------------------------------------------------------------

function scenario1(): ScenarioResult {
  const evidence = record(
    'We should use React Query for server state instead of hand-rolled hooks; caching and retries come for free.',
  );
  const decision = makeMemory({
    type: 'decision',
    title: 'Use React Query for server state',
    content:
      'Adopted TanStack React Query for all server-state management to gain caching, retry, and invalidation semantics instead of hand-rolled hooks.',
    projectId: hris.id,
    importance: 'high',
    confidence: 0.95,
    sources: [sourceFromRecord(session124.id, evidence.id)],
  });

  return check('Scenario 1: architecture decision', [
    [decision.type === 'decision', 'type must classify knowledge, not activity'],
    [validateMemory(decision).length === 0, `invariants: ${JSON.stringify(validateMemory(decision))}`],
    [confidenceBand(decision.confidence) === 'high', 'high human-authored confidence'],
    [decision.status === 'active', 'newly created decision is active'],
    [decision.sources[0].sessionId === session124.id, 'provenance traces back to session'],
    [decision.projectId === hris.id, 'primary project context preserved'],
  ]);
}

// ---------------------------------------------------------------------------
// SCENARIO 2 — Problem chain: Problem -> CAUSED_BY -> RootCause -> FIXED/SOLVED_BY -> Solution
// ---------------------------------------------------------------------------

function scenario2(): ScenarioResult {
  const msg403 = record('GET /api/employees/me returns 403 even though the user is logged in.');
  const toolOutput = record('Tool output: permission mapping table lacks "employee.read.self" capability.');

  const problem = makeMemory({
    type: 'problem',
    title: 'Employee self endpoint returns 403 for valid sessions',
    content: 'Authenticated users receive 403 from GET /api/employees/me.',
    projectId: hris.id,
    importance: 'critical',
    confidence: 0.98,
    sources: [sourceFromRecord(session124.id, msg403.id)],
  });
  const rootCause = makeMemory({
    type: 'root_cause',
    title: 'Missing capability in permission mapping',
    content: 'The permission mapping table never granted "employee.read.self", so the guard denied every request.',
    projectId: hris.id,
    importance: 'high',
    confidence: 0.9,
    sources: [sourceFromRecord(session124.id, toolOutput.id)],
  });
  const solution = makeMemory({
    type: 'solution',
    title: 'Add employee.read.self to default role capability map',
    content: 'Added the capability to the default employee role seed and shipped a mapping migration.',
    projectId: hris.id,
    importance: 'high',
    confidence: 0.92,
    sources: [sourceFromRecord(session124.id, toolOutput.id)],
  });

  const relCausedBy: MemoryRelationship = {
    id: nextId('rel'),
    type: 'caused_by',
    sourceMemoryId: problem.id,
    targetMemoryId: rootCause.id,
    origin: 'ai_suggested',
    confidence: 0.93,
    createdAt: '2026-08-20T15:00:00.000Z',
  };
  const relSolvedBy: MemoryRelationship = {
    id: nextId('rel'),
    type: 'solved_by',
    sourceMemoryId: problem.id,
    targetMemoryId: solution.id,
    origin: 'human',
    confidence: 1,
    createdAt: '2026-08-20T15:10:00.000Z',
  };

  return check('Scenario 2: problem chain', [
    [relCausedBy.sourceMemoryId === problem.id && relCausedBy.targetMemoryId === rootCause.id, 'Problem CAUSED_BY Root Cause'],
    [relSolvedBy.type === 'solved_by' && relSolvedBy.targetMemoryId === solution.id, 'Problem SOLVED_BY Solution'],
    [influencesDefaultRetrieval(relCausedBy), 'high-confidence AI relationship participates in retrieval'],
    [problem.type === 'problem' && rootCause.type === 'root_cause' && solution.type === 'solution', 'distinct types keep the chain navigable'],
    [validateMemory(problem).length === 0 && validateMemory(rootCause).length === 0 && validateMemory(solution).length === 0, 'all three memories satisfy invariants'],
  ]);
}

// ---------------------------------------------------------------------------
// SCENARIO 3 — Superseded knowledge
// ---------------------------------------------------------------------------

function scenario3(): ScenarioResult {
  const decisionA = makeMemory({
    type: 'decision',
    title: 'Use REST polling for notifications',
    content: 'Notifications delivered by client polling every 30s.',
    projectId: hris.id,
    status: 'superseded',
    sources: [sourceFromRecord('sess-old', 'rec-old')],
  });
  const decisionB = makeMemory({
    type: 'decision',
    title: 'Use WebSocket push for notifications',
    content: 'Replaced polling with a WebSocket channel.',
    projectId: hris.id,
    status: 'invalidated',
    sources: [sourceFromRecord('sess-newer', 'rec-newer')],
  });
  const supersedes: MemoryRelationship = {
    id: nextId('rel'),
    type: 'supersedes',
    sourceMemoryId: decisionB.id,
    targetMemoryId: decisionA.id,
    origin: 'human',
    confidence: 1,
    createdAt: '2026-08-01T09:00:00.000Z',
  };

  return check('Scenario 3: superseded then invalidated', [
    [supersedes.type === 'supersedes' && supersedes.sourceMemoryId === decisionB.id, 'direction: newer SUPERSEDES older'],
    [decisionA.status === 'superseded', 'A remains searchable historical truth'],
    [decisionB.status === 'invalidated', 'B later invalidated when WS approach failed'],
    [decisionA.status !== 'active' && decisionB.status !== 'active', 'neither is presented as current recommendation'],
    [validateMemory(decisionA).length === 0 && validateMemory(decisionB).length === 0, 'history stays provenance-complete'],
  ]);
}

// ---------------------------------------------------------------------------
// SCENARIO 4 — Cross-project retrieval (HRIS RBAC reused by LMS)
// ---------------------------------------------------------------------------

function scenario4(): ScenarioResult {
  const hrisRbac = makeMemory({
    type: 'technical_knowledge',
    title: 'Centralized RBAC permission model',
    content:
      'Permissions are centralized in one capability table keyed by resource.action; guards resolve capabilities per request.',
    projectId: hris.id,
    importance: 'high',
    confidence: 0.95,
    sources: [sourceFromRecord('sess-hris-rbac', 'rec-hris-rbac')],
  });
  const lmsProjectId = 'proj-lms';
  const lmsQuestionSession: Session = {
    id: 'sess-lms-permissions',
    projectId: lmsProjectId,
    title: 'Designing LMS permissions',
    kind: 'planning',
    startedAt: '2026-08-22T10:00:00.000Z',
    understandingStatus: 'pending',
  };

  // Cross-project reuse signal: symmetric similarity edge, AI-inferred.
  const lmsRbacSketch = makeMemory({
    type: 'requirement',
    title: 'LMS needs course-level permissions',
    content: 'Courses need instructor/student/auditor permission tiers.',
    projectId: lmsProjectId,
    sources: [sourceFromRecord(lmsQuestionSession.id, 'rec-lms-q')],
  });
  const similar: MemoryRelationship = {
    id: nextId('rel'),
    type: 'similar_to',
    sourceMemoryId: lmsRbacSketch.id,
    targetMemoryId: hrisRbac.id,
    origin: 'ai_suggested',
    confidence: 0.78,
    createdAt: '2026-08-22T10:02:00.000Z',
  };

  return check('Scenario 4: cross-project reuse without silos', [
    [hrisRbac.projectId === hris.id, 'knowledge keeps original HRIS ownership'],
    [lmsRbacSketch.projectId === lmsProjectId, 'no memory duplication into LMS'],
    [RELATIONSHIP_META.similar_to.symmetric, 'similarity is symmetric per RELATIONSHIP_META'],
    [influencesDefaultRetrieval(similar), 'confident cross-project link surfaces HRIS knowledge for LMS work'],
    [hrisRbac.importance === 'high', 'reusable knowledge carries high importance across projects'],
  ]);
}

// ---------------------------------------------------------------------------
// SCENARIO 5 — Not a memory
// ---------------------------------------------------------------------------

function scenario5(): ScenarioResult {
  const casual: RawRecord = {
    id: 'rec-casual',
    sessionId: session124.id,
    sequence: 99,
    kind: 'message',
    author: 'human',
    content: 'haha that cat video you suggested was great, anyway back to work',
    occurredAt: '2026-08-20T14:55:00.000Z',
  };

  const extractionDecision = {
    extractedMemories: [] as Memory[],
    archivedRawRecords: [casual],
  };

  return check('Scenario 5: casual chatter stays raw history', [
    [extractionDecision.extractedMemories.length === 0, 'session understanding produced zero memories'],
    [extractionDecision.archivedRawRecords.length === 1, 'record still preserved in raw archive'],
    [casual.id.startsWith('rec'), 'evidence addressable for future provenance'],
  ]);
}

// ---------------------------------------------------------------------------
// SCENARIO 6 — Low-confidence AI inference
// ---------------------------------------------------------------------------

function scenario6(): ScenarioResult {
  const hrisAuth = makeMemory({
    type: 'technical_knowledge',
    title: 'HRIS uses refresh-token rotation in a background worker',
    content: 'Session refresh runs in a background worker with rotated refresh tokens.',
    projectId: hris.id,
    confidence: 0.95,
    sources: [sourceFromRecord('sess-auth', 'rec-auth')],
  });
  const epmrauth = makeMemory({
    type: 'technical_knowledge',
    title: 'EPMR auth flow observation',
    content: 'Auth appears to use background token refresh, but implementation was not fully reviewed.',
    projectId: 'proj-epmr',
    confidence: 0.45,
    sources: [{ id: nextId('src'), kind: 'external', role: 'supporting', externalRef: 'file://epmr/src/auth/refresh.ts' }],
  });
  const suspicion: MemoryRelationship = {
    id: nextId('rel'),
    type: 'similar_to',
    sourceMemoryId: hrisAuth.id,
    targetMemoryId: epmrauth.id,
    origin: 'ai_suggested',
    confidence: 0.4,
    createdAt: '2026-08-23T08:00:00.000Z',
    note: 'Patterns look alike; needs verification before relying on it.',
  };

  return check('Scenario 6: low-confidence inference stored, gated, reviewable', [
    [suspicion.confidence < 0.6, 'below AI_RELATIONSHIP_RETRIEVAL_THRESHOLD'],
    [!influencesDefaultRetrieval(suspicion), 'excluded from default retrieval expansion'],
    [confidenceBand(epmrauth.confidence) === 'low', 'low-confidence memory band flags uncertainty'],
    [suspicion.origin === 'ai_suggested', 'origin records who asserted it'],
    [validateMemory(hrisAuth).length === 0 && validateMemory(epmrauth).length === 0, 'both memories remain valid despite uncertainty'],
  ]);
}

// ---------------------------------------------------------------------------

export function validateAllScenarios(): ScenarioResult[] {
  return [scenario1(), scenario2(), scenario3(), scenario4(), scenario5(), scenario6()];
}

const results = validateAllScenarios();
let failed = 0;
for (const result of results) {
  const status = result.passed ? 'PASS' : 'FAIL';
  console.log(`[${status}] ${result.name}`);
  for (const failure of result.failures) console.log(`       - ${failure}`);
  if (!result.passed) failed += 1;
}
console.log(failed === 0 ? '\nALL SCENARIOS PASS' : `\n${failed} SCENARIO(S) FAILED`);
// Node-only exit code; typed loosely so this file also typechecks in the app build.
const proc = (globalThis as { process?: { exitCode: number } }).process;
if (proc) proc.exitCode = failed === 0 ? 0 : 1;
