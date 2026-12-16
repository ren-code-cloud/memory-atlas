/**
 * Session resume bundle validation (read-only behavior) against the ISOLATED
 * database only. Seeds clearly-identified disposable test data, then proves
 * the resume operation creates nothing.
 *
 * Usage (PowerShell):
 *   $env:MEMORY_ATLAS_ISOLATED_DATABASE_URL="postgres://memory_atlas_test:<pw>@localhost:<port>/memory_atlas_isolated_test"
 *   pnpm exec tsx server/scripts/validate-session-resume.ts
 */
import { Pool } from 'pg';
import { generateUuid7 } from '../src/infrastructure/uuid7';
import { MemoryDecisionService } from '../src/application/services/memoryDecisionService';
import { MemoryExtractionService } from '../src/application/services/memoryExtractionService';
import { SessionResumeService } from '../src/application/services/sessionResumeService';
import { createPostgresStore, createMemoryDecisionRepository } from '../src/infrastructure/database/repositories';
import type { Memory } from '../../src/domain';

const failures: string[] = [];
let passed = 0;
function check(label: string, ok: boolean, detail?: string): void {
  console.log(`[${ok ? 'PASS' : 'FAIL'}] ${label}${!ok && detail ? ` — ${detail}` : ''}`);
  if (ok) passed += 1;
  else failures.push(label);
}
const nowIso = () => new Date().toISOString();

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
  } finally {
    await probe.end();
  }
  process.env.DATABASE_URL = raw;
  const connection = await import('../src/infrastructure/database/connection');
  await connection.closePool().catch(() => undefined);
  return raw;
}

function memoryProposal(id: string, projectId: string, sessionId: string, recordId: string,
  type: Memory['type'], title: string): Memory {
  return {
    id, type, scope: 'project', projectId, featureIds: [],
    title, content: `${title}. Disposable resume verification content with enough detail.`,
    summary: `${title} summary.`, importance: 'medium', confidence: 0.9,
    status: 'active', origin: 'human',
    sources: [{ id: generateUuid7(), kind: 'raw_record', role: 'primary', sessionId, recordId }],
    tags: ['resume-test'], createdAt: nowIso(), updatedAt: nowIso(),
  };
}

async function counts(pool: Pool): Promise<string> {
  const r = await pool.query(`SELECT
    (SELECT count(*) FROM memories) AS m,
    (SELECT count(*) FROM memory_decisions) AS d,
    (SELECT count(*) FROM memory_embeddings) AS e,
    (SELECT count(*) FROM memory_relationships) AS r,
    (SELECT count(*) FROM sessions) AS s,
    (SELECT count(*) FROM raw_records) AS rr`);
  return JSON.stringify(r.rows[0]);
}

async function main(): Promise<void> {
  const isolatedUrl = await useVerifiedIsolatedDatabase();
  console.log(`[isolated] target=${isolatedUrl.replace(/:[^:@/]+@/, ':***@')}`);
  const pool = new Pool({ connectionString: isolatedUrl, connectionTimeoutMillis: 5_000 });
  try {
    const store = createPostgresStore();
    const decisionsRepo = createMemoryDecisionRepository();
    const decisions = new MemoryDecisionService(store, decisionsRepo, new MemoryExtractionService(store));
    const resume = new SessionResumeService(store, decisionsRepo);
    const before = await counts(pool);

    // Seed: project + session with 3 records --------------------------------
    const projectId = generateUuid7();
    await store.projects.create({
      id: projectId, name: 'resume-probe-project',
      description: 'Disposable resume verification project',
      status: 'active', createdAt: nowIso(), updatedAt: nowIso(),
    });
    const sessionId = generateUuid7();
    const recIds = [generateUuid7(), generateUuid7(), generateUuid7()];
    await store.sessions.createWithRecords({
      id: sessionId, projectId, title: 'Resume probe session',
      kind: 'coding_agent', startedAt: nowIso(), understandingStatus: 'pending',
      originTool: 'resume-probe',
    }, [
      { id: recIds[0], sessionId, sequence: 0, kind: 'message', author: 'human', content: 'We need retry logic.', occurredAt: nowIso() },
      { id: recIds[1], sessionId, sequence: 1, kind: 'message', author: 'agent', content: 'Retry three times with backoff.', occurredAt: nowIso() },
      { id: recIds[2], sessionId, sequence: 2, kind: 'note', author: 'agent', content: 'Backoff doubles each attempt.', occurredAt: nowIso() },
    ]);
    const memA = memoryProposal(generateUuid7(), projectId, sessionId, recIds[1], 'decision', 'Resume probe retry decision');
    const memB = memoryProposal(generateUuid7(), projectId, sessionId, recIds[2], 'unresolved_work', 'Resume probe open question');
    const runTag = Date.now().toString(36);
    const candA = (`${runTag}c`.padEnd(64, '0')).slice(0, 64);
    const approved = await decisions.decide(sessionId, { candidateId: candA, decision: 'approved', actor: 'human', proposal: memA });
    check('seed: memory approved', approved.decision.decision === 'approved' && approved.memory?.id === memA.id);
    const candB = (`${runTag}d`.padEnd(64, '0')).slice(0, 64);
    const approvedB = await decisions.decide(sessionId, { candidateId: candB, decision: 'approved', actor: 'human', proposal: memB });
    check('seed: open-thread memory approved', approvedB.memory?.id === memB.id);
    const candR = (`${runTag}e`.padEnd(64, '0')).slice(0, 64);
    await decisions.decide(sessionId, { candidateId: candR, decision: 'rejected', actor: 'human' });
    await store.relationships.create({
      id: generateUuid7(), sourceMemoryId: memA.id, targetMemoryId: memB.id,
      type: 'related_to', origin: 'human', confidence: 0.8, createdAt: nowIso(),
    });
    const seeded = await counts(pool);

    // Resume ------------------------------------------------------------------
    const bundle = await resume.resume(sessionId);
    check('resume: readOnly + generatedAt', bundle.readOnly === true && typeof bundle.generatedAt === 'string');
    check('resume: session identity', bundle.session.id === sessionId && bundle.session.title === 'Resume probe session');
    check('resume: recordCount', bundle.session.recordCount === 3, `got ${bundle.session.recordCount}`);
    check('resume: reconstruction entries', bundle.reconstruction.entries.length === 3);
    check('resume: linked memories', bundle.linkedMemories.length === 2,
      `got ${bundle.linkedMemories.length}`);
    const memView = bundle.linkedMemories.find((m) => m.id === memA.id);
    check('resume: evidence recordIds bound', (memView?.evidenceRecordIds ?? []).includes(recIds[1]));
    check('resume: relationship listed',
      (memView?.relationships ?? []).some((r) => r.otherMemoryId === memB.id && r.type === 'related_to'));
    check('resume: decisions listed (mixed outcomes preserved)',
      bundle.decisions.length === 3 &&
      bundle.decisions.some((d) => d.decision === 'approved') &&
      bundle.decisions.some((d) => d.decision === 'rejected'));
    check('resume: open threads', bundle.openThreads.length === 1 && bundle.openThreads[0].memoryId === memB.id);
    check('resume: unknowns marked (pending + mixed)',
      bundle.unknowns.some((u) => /not yet understood/i.test(u)) &&
      bundle.unknowns.some((u) => /mixed decision/i.test(u)), bundle.unknowns.join(' | '));

    // Read-only guarantee: store counts identical (no writes by resume) ---------
    const bundle2 = await resume.resume(sessionId);
    void bundle2;
    const after = await counts(pool);
    check('resume: zero writes (counts identical)', after === seeded, `before=${seeded} after=${after}`);

    // Unknown session -----------------------------------------------------------
    let notFound = '';
    try { await resume.resume(generateUuid7()); }
    catch (error) { notFound = (error as Error).constructor.name; }
    check('resume: unknown session 404s', notFound.includes('NotFound'), notFound || 'no throw');
    void before;
  } finally {
    await pool.end();
    const { closePool } = await import('../src/infrastructure/database/connection');
    await closePool().catch(() => undefined);
  }
  console.log(`\nsession resume: ${passed} passed, ${failures.length} failed`);
  if (failures.length > 0) {
    console.log(`failures:\n- ${failures.join('\n- ')}`);
    process.exit(1);
  }
}

main().catch((error: Error) => {
  console.error(`[FAIL] session resume: ${error.message}`);
  process.exit(1);
});
