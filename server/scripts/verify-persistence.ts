/**
 * End-to-end persistence validation.
 *
 * Seeds a realistic HRIS knowledge graph through the application ports,
 * proves database constraints reject impossible states, reconstructs the
 * full graph, and verifies round-trip fidelity.
 *
 * Run: pnpm run db:verify
 */
import { validateMemory } from '../../src/domain';
import type {
  Feature,
  Memory,
  MemoryRelationship,
  Project,
  RawRecord,
  Session,
} from '../../src/domain';
import { closePool, getPool } from '../src/infrastructure/database/connection';
import { createPostgresStore } from '../src/infrastructure/database/repositories';
import { normalizeTag } from '../src/infrastructure/database/repositories/memoryRepository';
import { generateUuid7 } from '../src/infrastructure/uuid7';

const T0 = '2026-08-20T13:00:00.000Z';

function iso(minutesOffset: number): string {
  return new Date(new Date(T0).getTime() + minutesOffset * 60_000).toISOString();
}

const failures: string[] = [];

function check(label: string, ok: boolean, detail?: string): void {
  console.log(`[${ok ? 'PASS' : 'FAIL'}] ${label}${!ok && detail ? ` — ${detail}` : ''}`);
  if (!ok) failures.push(label);
}

async function expectRejection(label: string, attempt: () => Promise<unknown>): Promise<void> {
  try {
    await attempt();
    check(label, false, 'operation unexpectedly succeeded');
  } catch {
    check(label, true);
  }
}

function stableStringify(value: unknown): string {
  if (Array.isArray(value)) return `[${value.map(stableStringify).join(',')}]`;
  if (value !== null && typeof value === 'object') {
    const entries = Object.entries(value as Record<string, unknown>)
      .filter(([, v]) => v !== undefined)
      .sort(([a], [b]) => a.localeCompare(b))
      .map(([k, v]) => `${JSON.stringify(k)}:${stableStringify(v)}`);
    return `{${entries.join(',')}}`;
  }
  return JSON.stringify(value);
}

function deepEqual(a: unknown, b: unknown): boolean {
  return stableStringify(a) === stableStringify(b);
}

function sortedSources(memory: Memory): Memory {
  return {
    ...memory,
    sources: [...memory.sources].sort((x, y) => x.id.localeCompare(y.id)),
    // Storage persists normalized, deduplicated tags.
    tags: [...new Set(memory.tags.map(normalizeTag))].sort(),
    featureIds: [...memory.featureIds].sort(),
  };
}

async function main(): Promise<void> {
  const store = createPostgresStore();

  // ---------------------------------------------------------------------
  // Realistic scenario: HRIS permission investigation
  // ---------------------------------------------------------------------

  const hris: Project = {
    id: generateUuid7(),
    name: 'HRIS',
    description: 'Human Resource Information System',
    status: 'active',
    createdAt: iso(-90),
    updatedAt: iso(-90),
  };
  await store.projects.create(hris);
  check('project persisted', (await store.projects.getById(hris.id))?.name === 'HRIS');

  const employeeMgmt: Feature = {
    id: generateUuid7(),
    projectId: hris.id,
    name: 'Employee Management',
    status: 'active',
  };
  await store.features.create(employeeMgmt);
  check(
    'feature linked to project',
    (await store.features.listByProject(hris.id)).some((f) => f.id === employeeMgmt.id),
  );

  const session: Session = {
    id: generateUuid7(),
    projectId: hris.id,
    title: 'Permission architecture investigation',
    kind: 'coding_agent',
    startedAt: iso(0),
    endedAt: iso(150),
    understandingStatus: 'understood',
    summary: 'Diagnosed 403 on employee self endpoint; chose centralized RBAC.',
    originTool: 'opencode',
  };
  await store.sessions.create(session);

  const humanMsg: RawRecord = {
    id: generateUuid7(),
    sessionId: session.id,
    sequence: 0,
    kind: 'message',
    author: 'human',
    content: 'GET /api/employees/me returns 403 even though the user is logged in.',
    occurredAt: iso(2),
  };
  const agentReply: RawRecord = {
    id: generateUuid7(),
    sessionId: session.id,
    sequence: 1,
    kind: 'message',
    author: 'agent',
    content:
      'The guard resolves capabilities per request; this capability is missing from the role mapping table entirely.',
    occurredAt: iso(6),
  };
  const toolOutput: RawRecord = {
    id: generateUuid7(),
    sessionId: session.id,
    sequence: 2,
    kind: 'tool_output',
    author: 'tool',
    content: 'query result: role_capabilities has no row for capability=employee.read.self',
    occurredAt: iso(9),
  };
  await store.rawRecords.createMany([humanMsg, agentReply, toolOutput]);
  check(
    'raw records persisted in order',
    (await store.rawRecords.listBySession(session.id)).map((r) => r.sequence).join(',') === '0,1,2',
  );

  function makeMemory(
    input: Omit<Memory, 'tags' | 'featureIds' | 'origin'> & {
      tags?: string[];
      featureIds?: string[];
      origin?: Memory['origin'];
    },
  ): Memory {
    return {
      ...input,
      tags: input.tags ?? [],
      featureIds: input.featureIds ?? [],
      origin: input.origin ?? 'human',
    };
  }

  // Old (legacy) decision — will be superseded.
  const legacyDecision = makeMemory({
    id: generateUuid7(),
    type: 'decision',
    scope: 'project' as const,
    projectId: hris.id,
    featureIds: [employeeMgmt.id],
    title: 'Use per-feature permission checks',
    content: 'Each feature module implements its own ad-hoc permission checks inline.',
    summary: 'Legacy approach: ad-hoc inline permission logic per feature.',
    importance: 'low' as const,
    confidence: 0.95,
    status: 'active' as const,
    tags: ['permissions'],
    sources: [{
      id: generateUuid7(),
      kind: 'human_entry' as const,
      role: 'primary' as const,
      sessionId: session.id,
      excerpt: undefined,
      note: 'Reconstructed from early HRIS planning notes.',
    }],
    createdAt: iso(-1440),
    updatedAt: iso(-1440),
    knowledgeEffectiveAt: iso(-1440),
  });

  const decision = makeMemory({
    id: generateUuid7(),
    type: 'decision',
    scope: 'project' as const,
    projectId: hris.id,
    featureIds: [employeeMgmt.id],
    title: 'Use centralized RBAC permissions',
    content:
      'All permission checks resolve against one centralized capability table keyed by resource.action; guards look up capabilities per request.',
    summary: 'Centralized RBAC capability table replaces per-feature checks.',
    importance: 'critical' as const,
    confidence: 0.97,
    status: 'active' as const,
    tags: ['RBAC', 'Permissions'],
    sources: [
      { id: generateUuid7(), kind: 'raw_record' as const, role: 'primary' as const, sessionId: session.id, recordId: agentReply.id },
      { id: generateUuid7(), kind: 'raw_record' as const, role: 'supporting' as const, sessionId: session.id, recordId: toolOutput.id },
    ],
    createdAt: iso(120),
    updatedAt: iso(120),
    knowledgeEffectiveAt: iso(110),
  });

  const problem = makeMemory({
    id: generateUuid7(),
    type: 'problem',
    scope: 'project' as const,
    projectId: hris.id,
    featureIds: [],
    title: 'Employee self endpoint returns 403 for valid sessions',
    content: 'Authenticated users receive 403 from GET /api/employees/me.',
    summary: '403 on employee self endpoint despite valid authentication.',
    importance: 'high' as const,
    confidence: 0.99,
    status: 'active' as const,
    sources: [{ id: generateUuid7(), kind: 'raw_record' as const, role: 'primary' as const, sessionId: session.id, recordId: humanMsg.id }],
    createdAt: iso(10),
    updatedAt: iso(10),
  });
  // One raw record supporting multiple memories.
  problem.sources.push({
    id: generateUuid7(),
    kind: 'raw_record' as const,
    role: 'supporting' as const,
    sessionId: session.id,
    recordId: toolOutput.id,
  });

  const rootCause = makeMemory({
    id: generateUuid7(),
    type: 'root_cause',
    scope: 'project' as const,
    projectId: hris.id,
    featureIds: [],
    title: 'Capability missing from permission mapping',
    content: 'The role_capabilities table never granted employee.read.self, so every request was denied.',
    summary: 'employee.read.self absent from role capability mapping.',
    importance: 'high' as const,
    confidence: 0.93,
    status: 'active' as const,
    tags: ['rbac'],
    sources: [{ id: generateUuid7(), kind: 'raw_record' as const, role: 'primary' as const, sessionId: session.id, recordId: toolOutput.id }],
    createdAt: iso(30),
    updatedAt: iso(30),
  });

  const solution = makeMemory({
    id: generateUuid7(),
    type: 'solution',
    scope: 'project' as const,
    projectId: hris.id,
    featureIds: [],
    title: 'Add employee.read.self to default role seed',
    content: 'Added the capability to the default employee role seed and shipped a mapping migration.',
    summary: 'Grant employee.read.self via role seed migration.',
    importance: 'medium' as const,
    confidence: 0.92,
    status: 'active' as const,
    sources: [{
      id: generateUuid7(),
      kind: 'external' as const,
      role: 'supporting' as const,
      externalRef: 'file://hris/migrations/0012_add_self_read_capability.sql',
    }],
    createdAt: iso(60),
    updatedAt: iso(60),
  });

  const globalPreference = makeMemory({
    id: generateUuid7(),
    type: 'lesson',
    scope: 'global' as const,
    projectId: null,
    featureIds: [],
    title: 'Owner prefers strict TypeScript everywhere',
    content: 'Across projects, the owner keeps strict mode on and avoids non-null assertions.',
    summary: 'Strict TypeScript, no non-null assertions.',
    importance: 'medium' as const,
    confidence: 1,
    status: 'active' as const,
    tags: ['TypeScript', 'typescript'],
    sources: [{ id: generateUuid7(), kind: 'human_entry' as const, role: 'primary' as const }],
    createdAt: iso(-2880),
    updatedAt: iso(-2880),
  });

  const allMemories = [legacyDecision, decision, problem, rootCause, solution, globalPreference];

  // Domain gate before persistence.
  const domainViolations = allMemories.flatMap((memory) => validateMemory(memory));
  check('domain validation passes for all six memories', domainViolations.length === 0,
    JSON.stringify(domainViolations));

  for (const memory of allMemories) await store.memories.save(memory);
  check(
    'six memories persisted',
    (await Promise.all(allMemories.map((m) => store.memories.getById(m.id)))).every(Boolean),
  );
  await store.sessions.setUnderstandingStatus(session.id, 'understood', session.summary);

  // Round-trip reconstruction fidelity (before any lifecycle mutation).
  for (const memory of allMemories) {
    const restored = await store.memories.getById(memory.id);
    const ok = deepEqual(sortedSources(restored as Memory), sortedSources(memory));
    if (!ok) {
      console.log('--- restored ---\n' + JSON.stringify(sortedSources(restored as Memory), null, 1));
      console.log('--- original ---\n' + JSON.stringify(sortedSources(memory), null, 1));
    }
    check(`round-trip reconstruction: ${memory.title}`, ok);
  }

  // Relationships.
  const causedBy: MemoryRelationship = {
    id: generateUuid7(),
    type: 'caused_by',
    sourceMemoryId: problem.id,
    targetMemoryId: rootCause.id,
    origin: 'ai_suggested',
    confidence: 0.93,
    createdAt: iso(35),
  };
  const solvedBy: MemoryRelationship = {
    id: generateUuid7(),
    type: 'solved_by',
    sourceMemoryId: rootCause.id,
    targetMemoryId: solution.id,
    origin: 'human',
    confidence: 1,
    createdAt: iso(65),
  };
  const supersedes: MemoryRelationship = {
    id: generateUuid7(),
    type: 'supersedes',
    sourceMemoryId: decision.id,
    targetMemoryId: legacyDecision.id,
    origin: 'human',
    confidence: 1,
    createdAt: iso(121),
  };
  await store.relationships.create(causedBy);
  await store.relationships.create(solvedBy);
  await store.relationships.create(supersedes);

  // Lifecycle transition driven by the supersedes semantics (domain-owned rule).
  await store.memories.setLifecycleStatus(legacyDecision.id, 'superseded');
  const supersededMemory = await store.memories.getById(legacyDecision.id);
  check(
    'superseded lifecycle stored with updated_at advanced',
    supersededMemory?.status === 'superseded' && supersededMemory.updatedAt > legacyDecision.createdAt,
  );

  const problemLinks = await store.relationships.listForMemory(problem.id);
  const rootCauseLinks = await store.relationships.listForMemory(rootCause.id);
  check(
    'problem ->caused_by-> root cause ->solved_by-> solution navigable',
    problemLinks.outgoing.some((r) => r.type === 'caused_by' && r.targetMemoryId === rootCause.id) &&
      rootCauseLinks.outgoing.some((r) => r.type === 'solved_by' && r.targetMemoryId === solution.id),
  );

  // Tag normalization: 'RBAC'/'rbac' collapse into one tag row.
  const tagRows = await getPool().query<{ name: string }>(
    `SELECT DISTINCT t.name FROM tags t WHERE t.name IN ('rbac', 'permissions', 'typescript')`,
  );
  check(
    'normalized tags deduplicated',
    tagRows.rows.map((r) => r.name).sort().join(',') === 'permissions,rbac,typescript',
  );
  check('tag normalization contract', normalizeTag('  Role   Based  RBAC ') === 'role based rbac');

  // Provenance shape: one memory, two raw-record sources; one record, two memories.
  const decisionRestored = await store.memories.getById(decision.id);
  check(
    'one memory carries two raw-record sources',
    decisionRestored!.sources.filter((s) => s.kind === 'raw_record').length === 2,
  );
  const toolRecordMemories = (await store.memories.listByProject(hris.id))
    .filter((m) => m.sources.some((s) => s.recordId === toolOutput.id));
  check('one raw record supports multiple memories', toolRecordMemories.length >= 2);

  // ---------------------------------------------------------------------
  // Impossible states must be rejected by the database.
  // ---------------------------------------------------------------------

  await expectRejection('REJECT global memory carrying projectId', () =>
    store.memories.save(makeMemory({
      id: generateUuid7(), type: 'lesson', scope: 'global', projectId: hris.id,
      title: 'bad', content: 'bad content', summary: 'bad',
      importance: 'low', confidence: 0.9, status: 'active',
      sources: [{ id: generateUuid7(), kind: 'human_entry', role: 'primary' }],
      createdAt: iso(0), updatedAt: iso(0),
    })));

  await expectRejection('REJECT excerpt longer than 280 chars', () =>
    store.memories.save(makeMemory({
      id: generateUuid7(), type: 'technical_knowledge', scope: 'global', projectId: null,
      title: 'long excerpt', content: 'content', summary: 'summary',
      importance: 'low', confidence: 0.9, status: 'active',
      sources: [{ id: generateUuid7(), kind: 'human_entry', role: 'primary',
        excerpt: 'x'.repeat(281) }],
      createdAt: iso(0), updatedAt: iso(0),
    })));

  await expectRejection('REJECT unknown memory type', () =>
    store.memories.save(makeMemory({
      id: generateUuid7(), type: 'conversation' as never, scope: 'global', projectId: null,
      title: 'bad type', content: 'content', summary: 'summary',
      importance: 'low', confidence: 0.9, status: 'active',
      sources: [{ id: generateUuid7(), kind: 'human_entry', role: 'primary' }],
      createdAt: iso(0), updatedAt: iso(0),
    })));

  await expectRejection('REJECT confidence outside 0..1', () =>
    store.memories.save(makeMemory({
      id: generateUuid7(), type: 'lesson', scope: 'global', projectId: null,
      title: 'overconfident', content: 'content', summary: 'summary',
      importance: 'low', confidence: 1.5, status: 'active',
      sources: [{ id: generateUuid7(), kind: 'human_entry', role: 'primary' }],
      createdAt: iso(0), updatedAt: iso(0),
    })));

  await expectRejection('REJECT self-referencing relationship', async () => {
    await store.relationships.create({
      id: generateUuid7(), type: 'related_to',
      sourceMemoryId: problem.id, targetMemoryId: problem.id,
      origin: 'system', confidence: 1, createdAt: iso(0),
    });
  });

  await expectRejection('REJECT reverse directional supersedes', () =>
    store.relationships.create({
      id: generateUuid7(), type: 'supersedes',
      sourceMemoryId: legacyDecision.id, targetMemoryId: decision.id,
      origin: 'ai_suggested', confidence: 0.8, createdAt: iso(122),
    }));

  await expectRejection('REJECT duplicate relationship edge', () =>
    store.relationships.create({ ...causedBy, id: generateUuid7() }));

  await expectRejection('REJECT raw_record source citing wrong session', () =>
    store.memories.save(makeMemory({
      id: generateUuid7(), type: 'problem', scope: 'project', projectId: hris.id,
      title: 'mismatched provenance', content: 'content', summary: 'summary',
      importance: 'low', confidence: 0.5, status: 'active',
      sources: [{ id: generateUuid7(), kind: 'raw_record', role: 'primary',
        sessionId: generateUuid7(), recordId: humanMsg.id }],
      createdAt: iso(0), updatedAt: iso(0),
    })));

  await expectRejection('REJECT external source without externalRef', () =>
    store.memories.save(makeMemory({
      id: generateUuid7(), type: 'lesson', scope: 'global', projectId: null,
      title: 'dangling external', content: 'content', summary: 'summary',
      importance: 'low', confidence: 0.9, status: 'active',
      sources: [{ id: generateUuid7(), kind: 'external', role: 'primary' }],
      createdAt: iso(0), updatedAt: iso(0),
    })));

  console.log(failures.length === 0 ? '\nE2E PERSISTENCE VALIDATION: ALL PASS'
    : `\nE2E PERSISTENCE VALIDATION: ${failures.length} FAILURE(S)`);
  if (failures.length > 0) process.exitCode = 1;
}

main()
  .catch((error: Error) => {
    console.error(error.message);
    process.exitCode = 1;
  })
  .finally(() => closePool());
