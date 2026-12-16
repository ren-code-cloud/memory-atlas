/**
 * Topic-candidate ledger validation (durable identity, evidence binding,
 * review continuity, task association, governance isolation, HTTP API)
 * against the ISOLATED database only.
 *
 * Usage (PowerShell):
 *   $pw = <isolated postgres password>
 *   $env:MEMORY_ATLAS_ISOLATED_DATABASE_URL="postgres://memory_atlas_test:$pw@localhost:5546/memory_atlas_isolated_test"
 *   $env:API_BASE="http://127.0.0.1:4321"
 *   pnpm exec tsx server/scripts/validate-topic-candidates.ts
 */
import { createHash } from 'node:crypto';
import { Pool } from 'pg';
import { generateUuid7 } from '../src/infrastructure/uuid7';
import {
  TopicCandidateLedgerService,
  computeCandidateFingerprint,
} from '../src/application/services/topicCandidateLedgerService';
import { TaskService } from '../src/application/services/taskService';
import {
  createPostgresStore,
  createMemoryDecisionRepository,
} from '../src/infrastructure/database/repositories';
import { PostgresTaskRepository } from '../src/infrastructure/database/repositories/taskRepository';
import { PostgresTopicCandidateRepository } from '../src/infrastructure/database/repositories/topicCandidateRepository';

const API = process.env.API_BASE ?? 'http://127.0.0.1:4310';
const failures: string[] = [];
let passed = 0;
function check(label: string, ok: boolean, detail?: string): void {
  console.log(`[${ok ? 'PASS' : 'FAIL'}] ${label}${!ok && detail ? ` -- ${detail}` : ''}`);
  if (ok) passed += 1;
  else failures.push(label);
}
const nowIso = () => new Date().toISOString();
let seq = 0;
const RUN_SALT = `${Date.now().toString(36)}${(seq++).toString(36)}`;
const uniq = () => `${Date.now().toString(36)}${((seq += 1)).toString(36)}`;
const HEX = (tag: string) => createHash('sha256').update(`p508c-${RUN_SALT}-${tag}`).digest('hex');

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
  if (decodeURIComponent(parsed.username) !== 'memory_atlas_test') {
    throw new Error('Refusing to run: unexpected isolated user');
  }
  if (parsed.port !== '5546') {
    throw new Error(`Refusing to run: expected isolated port 5546 (got ${parsed.port || 'default'})`);
  }
  const probe = new Pool({ connectionString: raw, connectionTimeoutMillis: 5_000 });
  try {
    const identity = await probe.query('SELECT current_database() AS db, version() AS ver');
    if (identity.rows[0].db !== 'memory_atlas_isolated_test') throw new Error('identity mismatch');
    if (!/PostgreSQL 17\./.test(identity.rows[0].ver as string)) throw new Error('expected PostgreSQL 17');
    const migs = await probe.query(
      "SELECT count(*)::int n FROM schema_migrations WHERE name = '0017_topic_candidates.sql'");
    if (migs.rows[0].n !== 1) throw new Error('Refusing to run: migration 0017 not applied');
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
  console.log(`[api] target=${API}`);
  const pool = new Pool({ connectionString: isolatedUrl, connectionTimeoutMillis: 5_000 });
  try {
    const store = createPostgresStore();
    const candidates = new PostgresTopicCandidateRepository();
    const tasks = new PostgresTaskRepository();
    const svc = new TopicCandidateLedgerService(store, candidates, tasks);
    const taskSvc = new TaskService(store, tasks);

    // Governance baseline: candidate work must never touch these tables.
    const govCounts = async () => {
      const r = await pool.query(`SELECT (SELECT count(*) FROM memories) m,
        (SELECT count(*) FROM memory_decisions) d, (SELECT count(*) FROM memory_embeddings) e,
        (SELECT count(*) FROM memory_relationships) r`);
      return JSON.stringify(r.rows[0]);
    };
    const govBefore = await govCounts();

    // Seed project + sessions with records ------------------------------------
    const projectId = generateUuid7();
    await store.projects.create({
      id: projectId, name: `topic-candidates-${uniq()}`,
      description: 'Disposable topic-candidate project', status: 'active',
      createdAt: nowIso(), updatedAt: nowIso(),
    });
    const sessionId = generateUuid7();
    const recIds = [generateUuid7(), generateUuid7(), generateUuid7(), generateUuid7(), generateUuid7(), generateUuid7()];
    await store.sessions.createWithRecords({
      id: sessionId, projectId, title: 'Topic candidate probe session',
      kind: 'coding_agent', startedAt: nowIso(), understandingStatus: 'pending',
      originTool: 'topic-candidate-probe',
    }, recIds.map((id, i) => ({
      id, sessionId, sequence: i, kind: 'message',
      author: i % 2 === 0 ? 'human' : 'agent',
      content: `Probe record ${i} about retry policy and caching.`,
      occurredAt: nowIso(),
    } as never)));
    const sessionB = generateUuid7();
    const recB = [generateUuid7(), generateUuid7()];
    await store.sessions.createWithRecords({
      id: sessionB, projectId, title: 'Second probe session',
      kind: 'chat', startedAt: nowIso(), understandingStatus: 'pending', originTool: 'probe',
    }, recB.map((id, i) => ({
      id, sessionId: sessionB, sequence: i, kind: 'message', author: 'human',
      content: `Second session record ${i}.`, occurredAt: nowIso(),
    } as never)));
    const project2 = generateUuid7();
    await store.projects.create({
      id: project2, name: `topic-candidates-other-${uniq()}`,
      description: 'other project', status: 'active', createdAt: nowIso(), updatedAt: nowIso(),
    });
    const sessionOther = generateUuid7();
    const recOther = generateUuid7();
    await store.sessions.createWithRecords({
      id: sessionOther, projectId: project2, title: 'Other project session',
      kind: 'chat', startedAt: nowIso(), understandingStatus: 'pending', originTool: 'probe',
    }, [{ id: recOther, sessionId: sessionOther, sequence: 0, kind: 'message', author: 'human', content: 'Hi.', occurredAt: nowIso() } as never]);

    // A. Fingerprint identity (pure function) -----------------------------------
    const base = {
      sessionId, sourceRecordIds: [recIds[0], recIds[1]],
      title: 'Retry policy', summary: 'Decide the retry policy for flaky calls.',
      knowledgeHash: HEX('kh1'),
    };
    check('fp: deterministic', computeCandidateFingerprint(base) === computeCandidateFingerprint(base));
    check('fp: record order normalized',
      computeCandidateFingerprint(base) === computeCandidateFingerprint({ ...base, sourceRecordIds: [recIds[1], recIds[0]] }));
    check('fp: title whitespace normalized',
      computeCandidateFingerprint(base) === computeCandidateFingerprint({ ...base, title: '  Retry   policy ' }));
    check('fp: different evidence differs',
      computeCandidateFingerprint(base) !== computeCandidateFingerprint({ ...base, sourceRecordIds: [recIds[2], recIds[3]] }));
    check('fp: different title differs',
      computeCandidateFingerprint(base) !== computeCandidateFingerprint({ ...base, title: 'Caching strategy' }));
    check('fp: same title different evidence differs',
      computeCandidateFingerprint(base) !== computeCandidateFingerprint({
        sessionId: sessionB, sourceRecordIds: recB, title: 'Retry policy',
        summary: 'Decide the retry policy for flaky calls.',
      }));
    check('fp: knowledge change differs',
      computeCandidateFingerprint(base) !== computeCandidateFingerprint({ ...base, knowledgeHash: HEX('kh2') }));

    // B. Registration -------------------------------------------------------------
    const reg1 = await svc.registerCandidate({
      sessionId, sourceRecordIds: [recIds[0], recIds[1]],
      title: 'Retry policy', summary: 'Decide the retry policy for flaky calls.',
      confidence: 0.7, knowledgeHash: HEX('kh1'),
    });
    check('db: register creates discovered candidate',
      reg1.created && reg1.candidate.status === 'discovered' && reg1.candidate.taskId === null);
    check('db: project inherited from session', reg1.candidate.projectId === projectId);
    check('db: sequence range preserved',
      reg1.candidate.sourceSequenceRange.first === 0 && reg1.candidate.sourceSequenceRange.last === 1,
      JSON.stringify(reg1.candidate.sourceSequenceRange));
    check('db: confidence survives persistence', reg1.candidate.confidence === 0.7);
    const hist1 = await svc.getReviewHistory(reg1.candidate.id);
    check('db: registration history has one birth event',
      hist1.length === 1 && hist1[0].fromStatus === 'discovered' && hist1[0].toStatus === 'discovered',
      `len=${hist1.length}`);
    const regReplay = await svc.registerCandidate({
      sessionId, sourceRecordIds: [recIds[1], recIds[0]],
      title: 'Retry policy', summary: 'Decide the retry policy for flaky calls.',
      confidence: 0.7, knowledgeHash: HEX('kh1'),
    });
    check('db: identical evidence+content replays same candidate',
      !regReplay.created && regReplay.candidate.id === reg1.candidate.id);
    check('db: replay appends no history',
      (await svc.getReviewHistory(reg1.candidate.id)).length === 1);
    const reg2 = await svc.registerCandidate({
      sessionId, sourceRecordIds: [recIds[2], recIds[3]],
      title: 'Retry policy', summary: 'A different topic that happens to share a title.',
      knowledgeHash: HEX('kh3'),
    });
    check('db: same session different topics stay distinct', reg2.created &&
      reg2.candidate.id !== reg1.candidate.id);
    const reg3 = await svc.registerCandidate({
      sessionId, sourceRecordIds: [recIds[2], recIds[3]],
      title: 'Caching strategy', summary: 'Overlapping evidence, different content.',
      knowledgeHash: HEX('kh4'),
    });
    check('db: overlapping evidence with different content stays distinct',
      reg3.created && reg3.candidate.id !== reg2.candidate.id);
    const regB = await svc.registerCandidate({
      sessionId: sessionB, sourceRecordIds: recB,
      title: 'Retry policy', summary: 'Decide the retry policy for flaky calls.',
    });
    check('db: same title across sessions stays distinct (no title-only dedup)',
      regB.created && regB.candidate.id !== reg1.candidate.id);

    // B2. Evidence validation -------------------------------------------------------
    const badEmpty = await svc.registerCandidate({
      sessionId, sourceRecordIds: [], title: 'T', summary: 'S',
    }).then(() => 'no-throw').catch((e) => (e as Error).constructor.name);
    check('db: empty evidence rejected', badEmpty.includes('Validation'), badEmpty);
    const badUnknown = await svc.registerCandidate({
      sessionId, sourceRecordIds: [generateUuid7()], title: 'T', summary: 'S',
    }).then(() => 'no-throw').catch((e) => (e as Error).constructor.name);
    check('db: unknown record rejected', badUnknown.includes('Validation'), badUnknown);
    const badCross = await svc.registerCandidate({
      sessionId, sourceRecordIds: [recOther], title: 'T', summary: 'S',
    }).then(() => 'no-throw').catch((e) => (e as Error).constructor.name);
    check('db: cross-session record rejected', badCross.includes('Validation'), badCross);
    const badSession = await svc.registerCandidate({
      sessionId: generateUuid7(), sourceRecordIds: [recIds[0]], title: 'T', summary: 'S',
    }).then(() => 'no-throw').catch((e) => (e as Error).constructor.name);
    check('db: unknown session rejected', badSession.includes('NotFound'), badSession);
    const badTitle = await svc.registerCandidate({
      sessionId, sourceRecordIds: [recIds[0]], title: '  ', summary: 'S',
    }).then(() => 'no-throw').catch((e) => (e as Error).constructor.name);
    check('db: missing title rejected', badTitle.includes('Validation'), badTitle);
    const badConf = await svc.registerCandidate({
      sessionId, sourceRecordIds: [recIds[0]], title: 'T', summary: 'S', confidence: 2,
    }).then(() => 'no-throw').catch((e) => (e as Error).constructor.name);
    check('db: out-of-range confidence rejected', badConf.includes('Validation'), badConf);

    // B3. Registration-time task validation ------------------------------------------
    const taskReg = await taskSvc.registerTask({
      projectId, originSessionId: sessionId, seqFirst: 0, seqLastExclusive: 2,
      fingerprint: HEX('task1'), fingerprintVersion: 'task-boundary-v1', reportedOutcome: 'unknown',
    });
    const regWithTask = await svc.registerCandidate({
      sessionId, sourceRecordIds: [recIds[4]], title: 'With task',
      summary: 'Candidate deterministically tied to a task.', taskId: taskReg.task.id,
    });
    check('db: valid task association at registration',
      regWithTask.created && regWithTask.candidate.taskId === taskReg.task.id);
    const badTask = await svc.registerCandidate({
      sessionId, sourceRecordIds: [recIds[5]], title: 'Bad task',
      summary: 'Unknown task must fail.', taskId: generateUuid7(),
    }).then(() => 'no-throw').catch((e) => (e as Error).constructor.name);
    check('db: unknown task FK rejected', badTask.includes('NotFound'), badTask);
    const otherTask = await taskSvc.registerTask({
      projectId: project2, originSessionId: sessionOther, seqFirst: 0, seqLastExclusive: 1,
      fingerprint: HEX('task2'), fingerprintVersion: 'task-boundary-v1', reportedOutcome: 'unknown',
    });
    const crossTask = await svc.registerCandidate({
      sessionId, sourceRecordIds: [recIds[5]], title: 'Cross task',
      summary: 'Cross-project task must fail.', taskId: otherTask.task.id,
    }).then(() => 'no-throw').catch((e) => (e as Error).constructor.name);
    check('db: cross-project task rejected', crossTask.includes('Validation'), crossTask);
    const nullTask = await svc.registerCandidate({
      sessionId, sourceRecordIds: [recIds[5]], title: 'No task',
      summary: 'Null task association is usable.', taskId: null,
    });
    check('db: null task association usable', nullTask.created && nullTask.candidate.taskId === null);

    // B4. Concurrent registration -------------------------------------------------------
    const concInputs = Array.from({ length: 5 }, () => ({
      sessionId, sourceRecordIds: [recIds[0], recIds[4]],
      title: 'Concurrent topic', summary: 'Raced registration must converge.',
      knowledgeHash: HEX('kh-conc'),
    }));
    const concResults = await Promise.all(concInputs.map((input) => svc.registerCandidate(input)));
    const concIds = new Set(concResults.map((r) => r.candidate.id));
    check('db: concurrent registration converges',
      concIds.size === 1 && concResults.filter((r) => r.created).length === 1,
      `ids=${concIds.size} created=${concResults.filter((r) => r.created).length}`);
    const concId = concResults[0].candidate.id;

    // C. Task association ---------------------------------------------------------------
    const assoc = await svc.associateTask(nullTask.candidate.id, { taskId: taskReg.task.id });
    check('db: associate valid task', assoc.taskId === taskReg.task.id);
    const assocHist = await svc.getReviewHistory(nullTask.candidate.id);
    check('db: association recorded in history',
      assocHist.some((e) => e.note === `task associated: ${taskReg.task.id}`),
      `events=${assocHist.length}`);
    const assocBad = await svc.associateTask(nullTask.candidate.id, { taskId: generateUuid7() })
      .then(() => 'no-throw').catch((e) => (e as Error).constructor.name);
    check('db: associate unknown task 404s', assocBad.includes('NotFound'), assocBad);
    const assocCross = await svc.associateTask(nullTask.candidate.id, { taskId: otherTask.task.id })
      .then(() => 'no-throw').catch((e) => (e as Error).constructor.name);
    check('db: associate cross-project task rejected', assocCross.includes('Validation'), assocCross);
    const cleared = await svc.associateTask(nullTask.candidate.id, { taskId: null });
    check('db: task association clears to null', cleared.taskId === null);

    // D. Review continuity ------------------------------------------------------------------
    const r1 = await svc.reviewCandidate(reg1.candidate.id, { toStatus: 'awaiting_review' });
    check('db: discovered -> awaiting_review', r1.created && r1.candidate.status === 'awaiting_review');
    const r2 = await svc.reviewCandidate(reg1.candidate.id, { toStatus: 'in_review', actor: 'reviewer-1' });
    check('db: awaiting_review -> in_review', r2.created && r2.candidate.status === 'in_review');
    const rDup = await svc.reviewCandidate(reg1.candidate.id, { toStatus: 'in_review' });
    check('db: duplicate same-status review idempotent',
      !rDup.created && (await svc.getReviewHistory(reg1.candidate.id)).length === 3,
      `history=${(await svc.getReviewHistory(reg1.candidate.id)).length}`);
    const rBad = await svc.reviewCandidate(reg1.candidate.id, { toStatus: 'discovered' })
      .then(() => 'no-throw').catch((e) => (e as Error).constructor.name);
    check('db: backward transition rejected', rBad.includes('Validation'), rBad);
    const rBadStatus = await svc.reviewCandidate(reg1.candidate.id, { toStatus: 'approved' })
      .then(() => 'no-throw').catch((e) => (e as Error).constructor.name);
    check('db: unknown review status rejected', rBadStatus.includes('Validation'), rBadStatus);
    const rMiss = await svc.reviewCandidate(generateUuid7(), { toStatus: 'accepted' })
      .then(() => 'no-throw').catch((e) => (e as Error).constructor.name);
    check('db: review of unknown candidate 404s', rMiss.includes('NotFound'), rMiss);
    const rAcc = await svc.reviewCandidate(reg1.candidate.id, { toStatus: 'accepted', note: 'good topic' });
    check('db: in_review -> accepted terminal', rAcc.created && rAcc.candidate.status === 'accepted');
    const rReopen = await svc.reviewCandidate(reg1.candidate.id, { toStatus: 'in_review' })
      .then(() => 'no-throw').catch((e) => (e as Error).constructor.name);
    check('db: terminal outcome cannot reopen', rReopen.includes('Conflict'), rReopen);
    const rReAcc = await svc.reviewCandidate(reg1.candidate.id, { toStatus: 'accepted' })
      .then(() => 'no-throw').catch((e) => (e as Error).constructor.name);
    check('db: duplicate terminal review rejected', rReAcc.includes('Conflict'), rReAcc);
    const rAssocTerminal = await svc.associateTask(reg1.candidate.id, { taskId: taskReg.task.id })
      .then(() => 'no-throw').catch((e) => (e as Error).constructor.name);
    check('db: terminal candidate keeps task association', rAssocTerminal.includes('Conflict'), rAssocTerminal);

    // D2. Deferred + rejected paths ------------------------------------------------------------
    await svc.reviewCandidate(reg2.candidate.id, { toStatus: 'awaiting_review' });
    const rDef = await svc.reviewCandidate(reg2.candidate.id, { toStatus: 'deferred' });
    check('db: awaiting_review -> deferred terminal', rDef.candidate.status === 'deferred');
    await svc.reviewCandidate(regB.candidate.id, { toStatus: 'in_review' });
    const rRej = await svc.reviewCandidate(regB.candidate.id, { toStatus: 'rejected' });
    check('db: in_review -> rejected terminal', rRej.candidate.status === 'rejected');

    // D3. Undecided listing -----------------------------------------------------------------------
    const undecided = await svc.listUndecided();
    const undecidedIds = new Set(undecided.map((c) => c.id));
    check('db: undecided excludes decided',
      !undecidedIds.has(reg1.candidate.id) && !undecidedIds.has(reg2.candidate.id) &&
      !undecidedIds.has(regB.candidate.id),
      `n=${undecided.length}`);
    check('db: undecided includes fresh candidates',
      undecidedIds.has(reg3.candidate.id) && undecidedIds.has(concId) && undecidedIds.has(nullTask.candidate.id),
      `n=${undecided.length}`);
    const scoped = await svc.listCandidates({ status: 'undecided', sessionId });
    check('db: undecided scopes by session',
      scoped.length > 0 && scoped.every((c) => c.sessionId === sessionId));
    const byTask = await svc.listCandidates({ taskId: taskReg.task.id });
    check('db: list scopes by task',
      byTask.some((c) => c.id === regWithTask.candidate.id), `n=${byTask.length}`);
    const fullHist = await svc.getReviewHistory(reg1.candidate.id);
    check('db: review history preserved in order',
      fullHist.length === 4 &&
      fullHist.map((e) => e.toStatus).join(',') === 'discovered,awaiting_review,in_review,accepted',
      fullHist.map((e) => e.toStatus).join(','));

    // D4. Concurrent terminal reviews ---------------------------------------------------------------
    const raceCand = await svc.registerCandidate({
      sessionId, sourceRecordIds: [recIds[0], recIds[2], recIds[4]],
      title: 'Race topic', summary: 'Concurrent terminal reviews must not contradict.',
    });
    await svc.reviewCandidate(raceCand.candidate.id, { toStatus: 'in_review' });
    const raceResults = await Promise.allSettled([
      svc.reviewCandidate(raceCand.candidate.id, { toStatus: 'accepted' }),
      svc.reviewCandidate(raceCand.candidate.id, { toStatus: 'rejected' }),
    ]);
    const raceOk = raceResults.filter((r) => r.status === 'fulfilled').length;
    const raceConflicts = raceResults.filter((r) =>
      r.status === 'rejected' && (r.reason as Error)?.constructor.name === 'ConflictError').length;
    const raceFinal = await svc.getCandidate(raceCand.candidate.id);
    const raceHist = await svc.getReviewHistory(raceCand.candidate.id);
    const terminalEvents = raceHist.filter((e) =>
      e.toStatus === 'accepted' || e.toStatus === 'rejected');
    check('db: concurrent terminal reviews converge without contradiction',
      raceOk === 1 && raceConflicts === 1 && terminalEvents.length === 1 &&
      (raceFinal.status === 'accepted' || raceFinal.status === 'rejected'),
      `ok=${raceOk} conflicts=${raceConflicts} terminalEvents=${terminalEvents.length}`);

    // E. Governance: no memory/proposal/embedding side effects ------------------------------------------
    check('gov: candidate work creates no memories/decisions/embeddings/relationships',
      (await govCounts()) === govBefore, `before=${govBefore} after=${await govCounts()}`);

    // F. HTTP API ------------------------------------------------------------------------------
    const apiCall = async (method: string, path: string, body?: unknown): Promise<{ status: number; json: any }> => {
      const res = await fetch(`${API}${path}`, {
        method, headers: { 'content-type': 'application/json' },
        body: body === undefined ? undefined : JSON.stringify(body),
      });
      return { status: res.status, json: await res.json().catch(() => null) };
    };
    const httpReg = await apiCall('POST', '/api/topic-candidates/register', {
      sessionId, sourceRecordIds: [recIds[3], recIds[5]],
      title: 'HTTP topic', summary: 'Registered through the HTTP boundary.',
      confidence: 0.5, knowledgeHash: HEX('kh-http'),
    });
    check('api: register 201 + created',
      httpReg.status === 201 && httpReg.json?.candidate?.id && httpReg.json?.created === true,
      `status=${httpReg.status}`);
    const httpId = httpReg.json?.candidate?.id as string;
    const httpReplay = await apiCall('POST', '/api/topic-candidates/register', {
      sessionId, sourceRecordIds: [recIds[5], recIds[3]],
      title: 'HTTP topic', summary: 'Registered through the HTTP boundary.',
      confidence: 0.5, knowledgeHash: HEX('kh-http'),
    });
    check('api: register replay converges',
      httpReplay.status === 201 && httpReplay.json?.candidate?.id === httpId && httpReplay.json?.created === false,
      `status=${httpReplay.status}`);
    const httpBad = await apiCall('POST', '/api/topic-candidates/register', {
      sessionId, sourceRecordIds: [generateUuid7()], title: 'Bad', summary: 'No evidence.',
    });
    check('api: fabricated evidence 400', httpBad.status === 400, `status=${httpBad.status}`);
    const httpGet = await apiCall('GET', `/api/topic-candidates/${httpId}`);
    check('api: get by id 200', httpGet.status === 200 && httpGet.json?.id === httpId, `status=${httpGet.status}`);
    const http404 = await apiCall('GET', `/api/topic-candidates/${generateUuid7()}`);
    check('api: get unknown 404', http404.status === 404, `status=${http404.status}`);
    const httpMalformed = await apiCall('GET', '/api/topic-candidates/not-a-uuid');
    check('api: get malformed 400', httpMalformed.status === 400, `status=${httpMalformed.status}`);
    const httpList = await apiCall('GET', `/api/topic-candidates?status=undecided&sessionId=${sessionId}`);
    check('api: undecided list contains fresh candidate',
      httpList.status === 200 && Array.isArray(httpList.json) &&
      (httpList.json as unknown[]).some((c: unknown) => (c as { id: string }).id === httpId),
      `status=${httpList.status}`);
    const httpBadList = await apiCall('GET', '/api/topic-candidates?status=bogus');
    check('api: bad status filter 400', httpBadList.status === 400, `status=${httpBadList.status}`);
    const httpHist = await apiCall('GET', `/api/topic-candidates/${httpId}/reviews`);
    check('api: review history 200 with birth event',
      httpHist.status === 200 && Array.isArray(httpHist.json) && httpHist.json.length === 1,
      `status=${httpHist.status} len=${(httpHist.json as unknown[])?.length}`);
    const httpReview = await apiCall('POST', `/api/topic-candidates/${httpId}/review`, { toStatus: 'in_review' });
    check('api: review transition 200',
      httpReview.status === 200 && httpReview.json?.candidate?.status === 'in_review',
      `status=${httpReview.status}`);
    const httpReviewBad = await apiCall('POST', `/api/topic-candidates/${httpId}/review`, { toStatus: 'discovered' });
    check('api: backward review 400', httpReviewBad.status === 400, `status=${httpReviewBad.status}`);
    const httpAccept = await apiCall('POST', `/api/topic-candidates/${httpId}/review`, { toStatus: 'accepted' });
    check('api: accept 200', httpAccept.status === 200, `status=${httpAccept.status}`);
    const httpReopen = await apiCall('POST', `/api/topic-candidates/${httpId}/review`, { toStatus: 'rejected' });
    check('api: reopen terminal 409', httpReopen.status === 409, `status=${httpReopen.status}`);
    const httpTask = await apiCall('POST', '/api/topic-candidates/register', {
      sessionId, sourceRecordIds: [recIds[1], recIds[5]],
      title: 'HTTP task topic', summary: 'Task association over HTTP.',
    });
    const httpTaskId = httpTask.json?.candidate?.id as string;
    const httpAssoc = await apiCall('POST', `/api/topic-candidates/${httpTaskId}/task`, { taskId: taskReg.task.id });
    check('api: task association 200',
      httpAssoc.status === 200 && httpAssoc.json?.taskId === taskReg.task.id,
      `status=${httpAssoc.status}`);
    const httpAssocCross = await apiCall('POST', `/api/topic-candidates/${httpTaskId}/task`, { taskId: otherTask.task.id });
    check('api: cross-project association 400', httpAssocCross.status === 400, `status=${httpAssocCross.status}`);
    const httpAssocMissing = await apiCall('POST', `/api/topic-candidates/${httpTaskId}/task`, { taskId: generateUuid7() });
    check('api: unknown task association 404', httpAssocMissing.status === 404, `status=${httpAssocMissing.status}`);
    // Neighbor resume behavior intact through the new code
    const sessResume = await apiCall('GET', `/api/sessions/${sessionId}/resume`);
    check('api: session resume still 200', sessResume.status === 200, `status=${sessResume.status}`);
    const taskResume = await apiCall('GET', `/api/tasks/${taskReg.task.id}/resume`);
    check('api: task resume still 200 readOnly',
      taskResume.status === 200 && taskResume.json?.readOnly === true, `status=${taskResume.status}`);
    const c1 = await govCounts();
    await apiCall('GET', `/api/topic-candidates?status=undecided`);
    await apiCall('GET', `/api/topic-candidates/${httpTaskId}/reviews`);
    check('api: candidate reads write nothing', (await govCounts()) === c1);
    check('gov: HTTP candidate work creates no memories/decisions/embeddings/relationships',
      (await govCounts()) === govBefore);
  } finally {
    await pool.end();
    const { closePool } = await import('../src/infrastructure/database/connection');
    await closePool().catch(() => undefined);
  }
  console.log(`\ntopic candidates: ${passed} passed, ${failures.length} failed`);
  if (failures.length > 0) {
    console.log(`failures:\n- ${failures.join('\n- ')}`);
    process.exit(1);
  }
}

main().catch((error: Error) => {
  console.error(`[FAIL] topic candidates: ${error.message}`);
  process.exit(1);
});
