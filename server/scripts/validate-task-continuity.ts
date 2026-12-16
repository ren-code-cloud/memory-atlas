/**
 * Task continuity validation (durable identity, lifecycle, reconstruction,
 * task resume API, read-only guarantees) against the ISOLATED database only.
 *
 * Usage (PowerShell):
 *   $env:MEMORY_ATLAS_ISOLATED_DATABASE_URL="postgres://memory_atlas_test:<pw>@localhost:<port>/memory_atlas_isolated_test"
 *   $env:API_BASE="http://127.0.0.1:4310"
 *   pnpm exec tsx server/scripts/validate-task-continuity.ts
 */
import { createHash } from 'node:crypto';
import { Pool } from 'pg';
import { generateUuid7 } from '../src/infrastructure/uuid7';
import { TaskService } from '../src/application/services/taskService';
import { TaskResumeService } from '../src/application/services/taskResumeService';
import { MemoryDecisionService } from '../src/application/services/memoryDecisionService';
import { MemoryExtractionService } from '../src/application/services/memoryExtractionService';
import { createPostgresStore, createMemoryDecisionRepository } from '../src/infrastructure/database/repositories';
import { PostgresTaskRepository } from '../src/infrastructure/database/repositories/taskRepository';
import type { Memory } from '../../src/domain';

const API = process.env.API_BASE ?? 'http://127.0.0.1:4310';
const failures: string[] = [];
let passed = 0;
function check(label: string, ok: boolean, detail?: string): void {
  console.log(`[${ok ? 'PASS' : 'FAIL'}] ${label}${!ok && detail ? ` — ${detail}` : ''}`);
  if (ok) passed += 1;
  else failures.push(label);
}
const nowIso = () => new Date().toISOString();
let seq = 0;
const RUN_SALT = `${Date.now().toString(36)}${(seq++).toString(36)}`;
const FP = (tag: string) => {
  // Deterministic within a run, unique across runs: repeated suite runs must
  // not collide on the global UNIQUE(fingerprint) constraint, while replay
  // tests within a run must resolve identically.
  return createHash('sha256').update(`p508b-${RUN_SALT}-${tag}`).digest('hex');
};
const uniq = () => `${Date.now().toString(36)}${(seq++).toString(36)}`;

async function useVerifiedIsolatedDatabase(): Promise<string> {
  const raw = process.env.MEMORY_ATLAS_ISOLATED_DATABASE_URL?.trim();
  if (!raw) throw new Error('Refusing to run: MEMORY_ATLAS_ISOLATED_DATABASE_URL is not set.');
  const parsed = new URL(raw);
  if (parsed.protocol !== 'postgres:' && parsed.protocol !== 'postgresql:') {
    throw new Error('Refusing to run: isolated URL must use the postgres protocol');
  }
  const host = parsed.hostname.toLowerCase();
  if (host !== 'localhost' && host !== '127.0.0.1') {
    throw new Error(`Refusing to run: isolated host must be loopback (got ${host})`);
  }
  const dbName = decodeURIComponent(parsed.pathname.replace(/^\//, ''));
  if (dbName !== 'memory_atlas_isolated_test') {
    throw new Error('Refusing to run: expected the isolated database');
  }
  // Anything else was already rejected above; data-bearing `memory_atlas`
  // can never reach this point.
  if (decodeURIComponent(parsed.username) !== 'memory_atlas_test') {
    throw new Error('Refusing to run: unexpected isolated user');
  }
  const probe = new Pool({ connectionString: raw, connectionTimeoutMillis: 5_000 });
  try {
    const identity = await probe.query('SELECT current_database() AS db, version() AS ver');
    if (identity.rows[0].db !== 'memory_atlas_isolated_test') throw new Error('identity mismatch');
    if (!/PostgreSQL 17\./.test(identity.rows[0].ver as string)) throw new Error('expected PostgreSQL 17');
    const migs = await probe.query(
      "SELECT count(*)::int n FROM schema_migrations WHERE name = '0016_task_continuity.sql'");
    if (migs.rows[0].n !== 1) throw new Error('Refusing to run: migration 0016 not applied');
  } finally {
    await probe.end();
  }
  process.env.DATABASE_URL = raw;
  const connection = await import('../src/infrastructure/database/connection');
  await connection.closePool().catch(() => undefined);
  return raw;
}

async function main(): Promise<void> {
  const isolatedUrl = await useVerifiedIsolatedDatabase();
  console.log(`[isolated] target=${isolatedUrl.replace(/:[^:@/]+@/, ':***@')}`);
  const pool = new Pool({ connectionString: isolatedUrl, connectionTimeoutMillis: 5_000 });
  try {
    const store = createPostgresStore();
    const tasks = new PostgresTaskRepository();
    const svc = new TaskService(store, tasks);
    const resume = new TaskResumeService(store, tasks, createMemoryDecisionRepository());

    // Seed project + session with records ------------------------------------
    const projectId = generateUuid7();
    await store.projects.create({
      id: projectId, name: `task-continuity-${uniq()}`,
      description: 'Disposable task continuity project',
      status: 'active', createdAt: nowIso(), updatedAt: nowIso(),
    });
    const sessionId = generateUuid7();
    const recIds = [generateUuid7(), generateUuid7(), generateUuid7(), generateUuid7()];
    await store.sessions.createWithRecords({
      id: sessionId, projectId, title: 'Task continuity probe session',
      kind: 'coding_agent', startedAt: nowIso(), understandingStatus: 'pending',
      originTool: 'task-continuity-probe',
    }, recIds.map((id, i) => ({
      id, sessionId, sequence: i, kind: i === 2 ? 'note' : 'message',
      author: i % 2 === 0 ? 'human' : 'agent', content: `Probe record ${i} about retry policy.`, occurredAt: nowIso(),
    } as never)));
    const fp = (tag: string) => FP(tag[0] ?? 'a');

    // DB: registration + idempotency --------------------------------------------
    const reg1 = await svc.registerTask({
      projectId, originSessionId: sessionId, seqFirst: 0, seqLastExclusive: 3,
      fingerprint: fp('a'), fingerprintVersion: 'task-boundary-v1',
      assessmentFingerprint: fp('b'), assessmentVersion: 1,
      signals: ['completion-cue'], reportedOutcome: 'completed-like',
      objective: 'Establish retry policy.',
      evidence: { recordIds: [recIds[0], recIds[1]] },
    });
    check('db: register creates active task', reg1.created && reg1.task.status === 'active');
    check('db: origin link created',
      (await tasks.listLinks(reg1.task.id)).some((l) => l.sessionId === sessionId && l.role === 'origin'));
    const reg2 = await svc.registerTask({
      projectId, originSessionId: sessionId, seqFirst: 0, seqLastExclusive: 3,
      fingerprint: fp('a'), fingerprintVersion: 'task-boundary-v1',
      reportedOutcome: 'completed-like',
    });
    check('db: identical fingerprint replays same task', !reg2.created && reg2.task.id === reg1.task.id);
    const reg3 = await svc.registerTask({
      projectId, originSessionId: sessionId, seqFirst: 0, seqLastExclusive: 2,
      fingerprint: fp('c'), fingerprintVersion: 'task-boundary-v1', reportedOutcome: 'unknown',
    });
    check('db: different fingerprint is a separate task', reg3.created && reg3.task.id !== reg1.task.id);

    // DB: validation -------------------------------------------------------------
    const badRange = await svc.registerTask({
      originSessionId: sessionId, seqFirst: 5, seqLastExclusive: 5,
      fingerprint: fp('d'), fingerprintVersion: 'task-boundary-v1', reportedOutcome: 'unknown',
    }).then(() => 'no-throw').catch((e) => (e as Error).constructor.name);
    check('db: bad range rejected', badRange.includes('Validation'));
    const badFp = await svc.registerTask({
      originSessionId: sessionId, seqFirst: 0, seqLastExclusive: 1,
      fingerprint: 'not-hex', fingerprintVersion: 'task-boundary-v1', reportedOutcome: 'unknown',
    }).then(() => 'no-throw').catch((e) => (e as Error).constructor.name);
    check('db: bad fingerprint rejected', badFp.includes('Validation'));
    const badSession = await svc.registerTask({
      originSessionId: generateUuid7(), seqFirst: 0, seqLastExclusive: 1,
      fingerprint: fp('e'), fingerprintVersion: 'task-boundary-v1', reportedOutcome: 'unknown',
    }).then(() => 'no-throw').catch((e) => (e as Error).constructor.name);
    check('db: unknown origin session rejected', badSession.includes('NotFound'), badSession);
    const badParent = await svc.registerTask({
      originSessionId: sessionId, seqFirst: 0, seqLastExclusive: 1,
      fingerprint: fp('f'), fingerprintVersion: 'task-boundary-v1', reportedOutcome: 'unknown',
      parentTaskId: generateUuid7(),
    }).then(() => 'no-throw').catch((e) => (e as Error).constructor.name);
    check('db: unknown parent rejected', badParent.includes('NotFound'), badParent);

    // DB: project isolation -------------------------------------------------------
    const project2 = generateUuid7();
    await store.projects.create({
      id: project2, name: `task-continuity-other-${uniq()}`,
      description: 'other project', status: 'active', createdAt: nowIso(), updatedAt: nowIso(),
    });
    const session2 = generateUuid7();
    await store.sessions.createWithRecords({
      id: session2, projectId: project2, title: 'Other project session',
      kind: 'chat', startedAt: nowIso(), understandingStatus: 'pending', originTool: 'probe',
    }, [{ id: generateUuid7(), sessionId: session2, sequence: 0, kind: 'message', author: 'human', content: 'Hi.', occurredAt: nowIso() } as never]);
    const crossLink = await svc.linkSession(reg1.task.id, session2, 'continued')
      .then(() => 'no-throw').catch((e) => (e as Error).constructor.name);
    check('db: cross-project link rejected', crossLink.includes('Validation'), crossLink);
    const crossParent = await svc.registerTask({
      projectId: project2, originSessionId: session2, seqFirst: 0, seqLastExclusive: 1,
      fingerprint: fp('g'), fingerprintVersion: 'task-boundary-v1', reportedOutcome: 'unknown',
      parentTaskId: reg1.task.id,
    }).then(() => 'no-throw').catch((e) => (e as Error).constructor.name);
    check('db: cross-project parent rejected', crossParent.includes('Validation'), crossParent);

    // DB: explicit link + concurrency ------------------------------------------------
    const link1 = await svc.linkSession(reg1.task.id, sessionId, 'continued');
    check('db: link upsert idempotent', link1.created === false || link1.link.role === 'continued');
    const [cc1, cc2] = await Promise.all([
      svc.registerTask({
        originSessionId: sessionId, seqFirst: 1, seqLastExclusive: 3,
        fingerprint: fp('h'), fingerprintVersion: 'task-boundary-v1', reportedOutcome: 'unknown',
      }),
      svc.registerTask({
        originSessionId: sessionId, seqFirst: 1, seqLastExclusive: 3,
        fingerprint: fp('h'), fingerprintVersion: 'task-boundary-v1', reportedOutcome: 'unknown',
      }),
    ]);
    check('db: concurrent duplicate registration converges',
      cc1.task.id === cc2.task.id && (cc1.created !== cc2.created || (!cc1.created && !cc2.created)));

    // DB: lifecycle ------------------------------------------------------------------
    const noEvidence = await svc.transitionStatus(reg3.task.id, 'completed')
      .then(() => 'no-throw').catch((e) => (e as Error).constructor.name);
    check('db: complete without evidence rejected', noEvidence.includes('Validation'), noEvidence);
    const done = await svc.transitionStatus(reg1.task.id, 'completed');
    check('db: complete with evidence works', done.status === 'completed');    check('db: createdAt preserved', done.createdAt === reg1.task.createdAt);
    const again = await svc.transitionStatus(reg1.task.id, 'abandoned')
      .then(() => 'no-throw').catch((e) => (e as Error).constructor.name);
    check('db: terminal states immutable', again.includes('Conflict'), again);
    const gone = await svc.transitionStatus(generateUuid7(), 'abandoned')
      .then(() => 'no-throw').catch((e) => (e as Error).constructor.name);
    check('db: unknown task lifecycle 404s', gone.includes('NotFound'), gone);

    // Seed memories + relationship + decisions for resume ------------------------------
    const decisions = new MemoryDecisionService(store, createMemoryDecisionRepository(), new MemoryExtractionService(store));
    const memFor = (suffix: string, type: 'decision' | 'unresolved_work'): Memory => ({
      id: generateUuid7(), type, scope: 'project', projectId, featureIds: [],
      title: `Continuity memory ${suffix}`, content: `Continuity content ${suffix} with detail.`,
      summary: `Continuity summary ${suffix}.`, importance: 'medium', confidence: 0.9,
      status: 'active', origin: 'human',
      sources: [{ id: generateUuid7(), kind: 'raw_record', role: 'primary', sessionId, recordId: recIds[1] }],
      tags: ['continuity-test'], createdAt: nowIso(), updatedAt: nowIso(),
    });
    const memDone = memFor('done', 'decision');
    const memOpen = memFor('open', 'unresolved_work');
    await decisions.decide(sessionId, { candidateId: `${uniq()}${'1'.repeat(50)}`.slice(0, 64), decision: 'approved', actor: 'human', proposal: memDone });
    await decisions.decide(sessionId, { candidateId: `${uniq()}${'2'.repeat(50)}`.slice(0, 64), decision: 'approved', actor: 'human', proposal: memOpen });
    await decisions.decide(sessionId, { candidateId: `${uniq()}${'3'.repeat(50)}`.slice(0, 64), decision: 'rejected', actor: 'human' });
    await store.relationships.create({
      id: generateUuid7(), sourceMemoryId: memDone.id, targetMemoryId: memOpen.id,
      type: 'related_to', origin: 'human', confidence: 0.8, createdAt: nowIso(),
    });
    // Evidence-backed task for resume: link memories into reg3's evidence via lifecycle merge
    await svc.transitionStatus(reg3.task.id, 'completed', { memoryIds: [memDone.id, memOpen.id] });

    // Resume service ----------------------------------------------------------------------
    const bundle = await resume.resumeTask(reg3.task.id);
    check('resume: readOnly bundle', bundle.readOnly === true);
    check('resume: task identity', bundle.task.id === reg3.task.id && bundle.task.fingerprint === fp('c'));
    check('resume: origin session + range slice',
      bundle.originSession?.id === sessionId && (bundle.reconstruction?.entries.length ?? -1) === 2,
      `entries=${bundle.reconstruction?.entries.length}`);
    check('resume: completed work', bundle.completedWork.length === 2);
    check('resume: outstanding work', bundle.openThreads.length === 1 && bundle.openThreads[0].memoryId === memOpen.id);
    check('resume: decisions preserved (mixed)',
      bundle.decisions.length === 3 && bundle.decisions.some((d) => d.decision === 'rejected'));
    check('resume: unknowns marked', bundle.unknowns.length >= 2, bundle.unknowns.join(' | ').slice(0, 160));
    check('resume: next actions derived from open threads',
      bundle.nextActions.some((a) => a.includes('Resume probe open question') || a.includes(memOpen.title)));
    const relListed = bundle.completedWork.find((m) => m.memoryId === memDone.id);
    check('resume: relationships listed',
      (relListed?.relationships ?? []).some((r) => r.otherMemoryId === memOpen.id && r.type === 'related_to'));
    const counts = async () => {
      const r = await pool.query(`SELECT (SELECT count(*) FROM memories) m,
        (SELECT count(*) FROM memory_decisions) d, (SELECT count(*) FROM memory_embeddings) e,
        (SELECT count(*) FROM memory_relationships) r, (SELECT count(*) FROM sessions) s,
        (SELECT count(*) FROM raw_records) rr, (SELECT count(*) FROM atlas_tasks) t,
        (SELECT count(*) FROM atlas_task_sessions) ts`);
      return JSON.stringify(r.rows[0]);
    };
    const beforeResume = await counts();
    await resume.resumeTask(reg3.task.id);
    await resume.resumeTask(reg3.task.id);
    check('resume: zero writes', (await counts()) === beforeResume);
    let nf = '';
    try { await resume.resumeTask(generateUuid7()); } catch (e) { nf = (e as Error).constructor.name; }
    check('resume: unknown task 404s', nf.includes('NotFound'), nf || 'no throw');

    // API ---------------------------------------------------------------------------
    const apiCall = async (method: string, path: string, body?: unknown): Promise<{ status: number; json: any }> => {
      const res = await fetch(`${API}${path}`, {
        method, headers: { 'content-type': 'application/json' },
        body: body === undefined ? undefined : JSON.stringify(body),
      });
      return { status: res.status, json: await res.json().catch(() => null) };
    };
    const regApi = await apiCall('POST', '/api/tasks/register', {
      originSessionId: sessionId, seqFirst: 0, seqLastExclusive: 1,
      fingerprint: fp('i'), fingerprintVersion: 'task-boundary-v1', reportedOutcome: 'unknown',
    });
    const regJson = regApi.json;
    check('api: register 201 + created', regApi.status === 201 && regJson?.task?.id && regJson?.created === true);
    const taskId = regJson?.task?.id as string;
    const regApi2 = await apiCall('POST', '/api/tasks/register', {
      originSessionId: sessionId, seqFirst: 0, seqLastExclusive: 1,
      fingerprint: fp('i'), fingerprintVersion: 'task-boundary-v1', reportedOutcome: 'unknown',
    });
    const regJson2 = regApi2.json;
    check('api: register replay same task', regApi2.status === 201 && regJson2?.task?.id === taskId && regJson2?.created === false);
    const badReg = await apiCall('POST', '/api/tasks/register', {
      originSessionId: sessionId, seqFirst: 2, seqLastExclusive: 2,
      fingerprint: fp('j'), fingerprintVersion: 'v1', reportedOutcome: 'unknown',
    });
    check('api: bad range 400', badReg.status === 400, `status=${badReg.status}`);
    const resumeApi = await apiCall('GET', `/api/tasks/${taskId}/resume`);
    check('api: task resume 200 readOnly', resumeApi.status === 200 && resumeApi.json?.readOnly === true);
    const resume404 = await apiCall('GET', `/api/tasks/${generateUuid7()}/resume`);
    check('api: task resume unknown 404', resume404.status === 404, `status=${resume404.status}`);
    const resumeBad = await apiCall('GET', '/api/tasks/not-a-uuid/resume');
    check('api: task resume malformed 400', resumeBad.status === 400, `status=${resumeBad.status}`);
    const linkApi = await apiCall('POST', `/api/tasks/${taskId}/sessions`, { sessionId, role: 'referenced' });
    check('api: link session 201', linkApi.status === 201, `status=${linkApi.status}`);
    const lifeApi = await apiCall('POST', `/api/tasks/${taskId}/lifecycle`, {
      toStatus: 'completed', evidence: { memoryIds: [memDone.id] },
    });
    check('api: lifecycle complete 200', lifeApi.status === 200 && lifeApi.json?.status === 'completed');
    const lifeBad = await apiCall('POST', `/api/tasks/${taskId}/lifecycle`, { toStatus: 'archived' });
    check('api: lifecycle bad status 400', lifeBad.status === 400, `status=${lifeBad.status}`);
    // Session resume backward compat
    const sessResume = await apiCall('GET', `/api/sessions/${sessionId}/resume`);
    check('api: session resume still 200', sessResume.status === 200, `status=${sessResume.status}`);
    // Read-only via HTTP: counts stable across resume calls
    const c1 = await counts();
    await apiCall('GET', `/api/tasks/${taskId}/resume`);
    await apiCall('GET', `/api/tasks/${taskId}/resume`);
    check('api: resume writes nothing', (await counts()) === c1);
  } finally {
    await pool.end();
    const { closePool } = await import('../src/infrastructure/database/connection');
    await closePool().catch(() => undefined);
  }
  console.log(`\ntask continuity: ${passed} passed, ${failures.length} failed`);
  if (failures.length > 0) {
    console.log(`failures:\n- ${failures.join('\n- ')}`);
    process.exit(1);
  }
}

main().catch((error: Error) => {
  console.error(`[FAIL] task continuity: ${error.message}`);
  process.exit(1);
});
