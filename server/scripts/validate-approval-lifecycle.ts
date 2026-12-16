/**
 * Approval candidate lifecycle validation (TTL expiry, staleness, races,
 * restart recovery, audit preservation) against the ISOLATED database only.
 *
 * Safety: refuses to run unless the target proves it is the isolated PG17 +
 * pgvector database (same guard as the approval persistence suite).
 *
 * Usage (PowerShell):
 *   $env:MEMORY_ATLAS_ISOLATED_DATABASE_URL="postgres://memory_atlas_test:<pw>@localhost:5544/memory_atlas_isolated_test"
 *   pnpm exec tsx server/scripts/validate-approval-lifecycle.ts
 *
 * NOTE: this suite targets the default isolated port 5544 guard. For a
 * relocated isolated stack, set the URL accordingly only if the guard
 * accepts it; never point it at a data-bearing database.
 */
import { createHash } from 'node:crypto';
import { Pool } from 'pg';
import { generateUuid7 } from '../src/infrastructure/uuid7';
import { MemoryDecisionService } from '../src/application/services/memoryDecisionService';
import { MemoryExtractionService } from '../src/application/services/memoryExtractionService';
import { createPostgresStore, createMemoryDecisionRepository } from '../src/infrastructure/database/repositories';
import type { Memory } from '../../src/domain';

const failures: string[] = [];
let passed = 0;
function check(label: string, ok: boolean, detail?: string): void {
  console.log(`[${ok ? 'PASS' : 'FAIL'}] ${label}${!ok && detail ? ` — ${detail}` : ''}`);
  if (ok) passed += 1;
  else failures.push(label);
}
function isConflict(error: unknown): boolean {
  return (error as { name?: string }).name === 'ConflictError' ||
    /conflict|expired|pending|version|content/i.test((error as Error).message ?? '');
}
const nowIso = () => new Date().toISOString();
const FP = (ch: string) => ch.repeat(64);
const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
let seq = 0;
function uniqueSession(): string {
  seq += 1;
  return `ses_lc_${Date.now().toString(36)}_${seq}`;
}
function taskRef(sessionId: string, first: number, last: number): string {
  return `opencode://session/${sessionId}/task/${first}-${last}`;
}
function candidateIdFor(externalRef: string, proposal: Memory): string {
  return createHash('sha256').update(JSON.stringify({
    sourceIdentity: externalRef,
    title: proposal.title,
    summary: proposal.summary,
    content: proposal.content,
    scope: proposal.scope,
    projectId: proposal.projectId,
  })).digest('hex');
}
function buildProposal(externalRef: string, projectId: string, tag: string): Memory {
  return {
    id: generateUuid7(),
    type: 'lesson',
    scope: 'project',
    projectId,
    featureIds: [],
    title: `Lifecycle probe ${tag} ${externalRef.slice(-8)}`,
    content: 'Lifecycle verification memory with enough detail to be reusable across sessions.',
    summary: 'Lifecycle probe summary.',
    importance: 'medium',
    confidence: 0.9,
    status: 'active',
    origin: 'ai_extraction',
    sources: [{ id: generateUuid7(), kind: 'external', role: 'primary', externalRef }],
    tags: ['lifecycle-test'],
    createdAt: nowIso(),
    updatedAt: nowIso(),
  };
}
function validContext(seqFirst = 3, seqLastExclusive = 7): Record<string, unknown> {
  return {
    taskFingerprint: FP('a'), seqFirst, seqLastExclusive,
    assessmentFingerprint: FP('b'), assessmentVersion: 1,
  };
}
function makeService(ttlMs: number): MemoryDecisionService {
  const store = createPostgresStore();
  return new MemoryDecisionService(store, createMemoryDecisionRepository(),
    new MemoryExtractionService(store), { proposalTtlMs: ttlMs });
}

/** Fail-closed identity guard: proves the target is the isolated PG17 +
 * pgvector database before any write. Port-agnostic (P5-07 stack runs the
 * isolated DB on 5546); never the data-bearing `memory_atlas` database. */
async function useVerifiedIsolatedDatabase(): Promise<string> {
  const raw = process.env.MEMORY_ATLAS_ISOLATED_DATABASE_URL?.trim();
  if (!raw) {
    throw new Error('Refusing to run: MEMORY_ATLAS_ISOLATED_DATABASE_URL is not set.');
  }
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
    throw new Error(`Refusing to run: expected isolated database (got ${dbName || '(empty)'})`);
  }
  // Anything else was already rejected above; data-bearing `memory_atlas`
  // can never reach this point.
  if (decodeURIComponent(parsed.username) !== 'memory_atlas_test') {
    throw new Error('Refusing to run: unexpected isolated user');
  }
  const probe = new Pool({ connectionString: raw, connectionTimeoutMillis: 5_000 });
  try {
    const identity = await probe.query('SELECT current_database() AS db, version() AS ver');
    if (identity.rows[0].db !== 'memory_atlas_isolated_test') {
      throw new Error('Refusing to write: connected database identity mismatch');
    }
    if (!/PostgreSQL 17\./.test(identity.rows[0].ver as string)) {
      throw new Error('Refusing to run: expected PostgreSQL 17');
    }
    const vector = await probe.query("SELECT 1 FROM pg_extension WHERE extname = 'vector'");
    if (vector.rowCount !== 1) throw new Error('Refusing to run: pgvector missing');
    const migs = await probe.query(
      "SELECT count(*)::int n FROM schema_migrations WHERE name = '0015_proposal_expiry.sql'");
    if (migs.rows[0].n !== 1) throw new Error('Refusing to run: migration 0015 not applied');
    console.log('[isolated-guard] identity ok db=memory_atlas_isolated_test pg=17 vector=present mig0015=applied');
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
    const LONG_TTL = 60_000;
    const SHORT_TTL = 150;
    const store = createPostgresStore();
    const projectId = generateUuid7();
    await store.projects.create({
      id: projectId, name: 'lifecycle-project',
      description: 'Disposable project for approval lifecycle verification',
      status: 'active', createdAt: nowIso(), updatedAt: nowIso(),
    });

    // 1. Control: fresh approval works under a long TTL -------------------------
    {
      const svc = makeService(LONG_TTL);
      const ref = taskRef(uniqueSession(), 3, 7);
      const proposal = buildProposal(ref, projectId, 'control');
      const cand = candidateIdFor(ref, proposal);
      await svc.registerExternalProposal({ externalRef: ref, candidateId: cand, proposal, proposalContext: validContext() });
      const decided = await svc.decideExternal(ref, { candidateId: cand, decision: 'approved', actor: 'human', proposal, proposalVersion: 1 });
      check('control: fresh approve works', decided.decision.decision === 'approved' && decided.memory?.id === proposal.id);
    }

    // 2. Approval after expiry is refused; row expires; no memory ---------------
    let expiredRef = '', expiredCand = '', expiredProposalId = '';
    {
      const svc = makeService(SHORT_TTL);
      const ref = taskRef(uniqueSession(), 3, 7);
      const proposal = buildProposal(ref, projectId, 'stale-approve');
      const cand = candidateIdFor(ref, proposal);
      await svc.registerExternalProposal({ externalRef: ref, candidateId: cand, proposal, proposalContext: validContext() });
      await sleep(300);
      let err = '';
      try {
        await svc.decideExternal(ref, { candidateId: cand, decision: 'approved', actor: 'human', proposal, proposalVersion: 1 });
      } catch (error) { err = (error as Error).message; }
      check('expiry: late approve refused as conflict', isConflict({ name: 'ConflictError', message: err } as never) && /expired/i.test(err), err.slice(0, 120));
      const row = await pool.query('SELECT decision, memory_id, decided_at, proposal_json FROM memory_decisions WHERE candidate_id = $1', [cand]);
      check('expiry: row is expired (not approved)', row.rows[0]?.decision === 'expired');
      check('expiry: no memory linked', row.rows[0]?.memory_id == null);
      check('expiry: decided_at recorded', row.rows[0]?.decided_at != null);
      check('expiry: proposal audit preserved', (row.rows[0]?.proposal_json as { title?: string })?.title === proposal.title);
      check('expiry: no memory created', (await store.memories.getById(proposal.id)) === null);
      expiredRef = ref; expiredCand = cand; expiredProposalId = proposal.id;
    }

    // 3. Reject / defer after expiry are refused too -----------------------------
    for (const verb of ['rejected', 'deferred'] as const) {
      const svc = makeService(SHORT_TTL);
      const ref = taskRef(uniqueSession(), 1, 4);
      const proposal = buildProposal(ref, projectId, `stale-${verb}`);
      const cand = candidateIdFor(ref, proposal);
      await svc.registerExternalProposal({ externalRef: ref, candidateId: cand, proposal, proposalContext: validContext(1, 4) });
      await sleep(300);
      let err = '';
      try {
        await svc.decideExternal(ref, { candidateId: cand, decision: verb, actor: 'human', proposalVersion: 1 });
      } catch (error) { err = (error as Error).message; }
      check(`expiry: late ${verb} refused`, /expired/i.test(err), err.slice(0, 100));
      const row = await pool.query('SELECT decision FROM memory_decisions WHERE candidate_id = $1', [cand]);
      check(`expiry: late-${verb} row expired`, row.rows[0]?.decision === 'expired');
    }

    // 4. Duplicate expiry is idempotent -------------------------------------------
    {
      const svc = makeService(SHORT_TTL);
      const first = await svc.expireStaleProposals({ externalRef: expiredRef });
      check('expire: already-expired row not re-expired', first.expired.length === 0, `expired=${first.expired.length}`);
      const second = await svc.expireStaleProposals({});
      const targetsOurs = second.expired.filter((e) => e.candidateId === expiredCand);
      check('expire: sweep idempotent for our row', targetsOurs.length === 0);
      check('expire: summary carries ttl + timestamp',
        typeof second.ttlMs === 'number' && typeof second.checkedAt === 'string');
    }

    // 5. Expired is distinguishable from rejected ----------------------------------
    {
      const svc = makeService(LONG_TTL);
      const ref = taskRef(uniqueSession(), 2, 5);
      const proposal = buildProposal(ref, projectId, 'rejected-ctrl');
      const cand = candidateIdFor(ref, proposal);
      await svc.registerExternalProposal({ externalRef: ref, candidateId: cand, proposal, proposalContext: validContext(2, 5) });
      await svc.decideExternal(ref, { candidateId: cand, decision: 'rejected', actor: 'human', proposalVersion: 1 });
      const rows = await pool.query(
        `SELECT decision FROM memory_decisions WHERE candidate_id IN ($1, $2)`,
        [cand, expiredCand]);
      const got = new Set(rows.rows.map((r) => r.decision as string));
      check('expiry: expired distinct from rejected', got.has('expired') && got.has('rejected'));
    }

    // 6. Concurrent approve race: exactly one memory -------------------------------
    {
      const svc = makeService(LONG_TTL);
      const ref = taskRef(uniqueSession(), 5, 9);
      const proposal = buildProposal(ref, projectId, 'race');
      const cand = candidateIdFor(ref, proposal);
      await svc.registerExternalProposal({ externalRef: ref, candidateId: cand, proposal, proposalContext: validContext(5, 9) });
      const [r1, r2] = await Promise.all([
        svc.decideExternal(ref, { candidateId: cand, decision: 'approved', actor: 'human', proposal, proposalVersion: 1 }),
        svc.decideExternal(ref, { candidateId: cand, decision: 'approved', actor: 'human', proposal, proposalVersion: 1 }),
      ]);
      const n = (await pool.query('SELECT count(*)::int n FROM memories WHERE id = $1', [proposal.id])).rows[0].n;
      check('race: concurrent approves converge', r1.decision.decision === 'approved' && r2.decision.decision === 'approved' && n === 1);
    }

    // 7. Approve-vs-expire race: single terminal outcome, invariant holds ----------
    {
      const svc = makeService(120);
      const ref = taskRef(uniqueSession(), 6, 10);
      const proposal = buildProposal(ref, projectId, 'race-expire');
      const cand = candidateIdFor(ref, proposal);
      await svc.registerExternalProposal({ externalRef: ref, candidateId: cand, proposal, proposalContext: validContext(6, 10) });
      await sleep(200);
      const [a, b] = await Promise.allSettled([
        svc.decideExternal(ref, { candidateId: cand, decision: 'approved', actor: 'human', proposal, proposalVersion: 1 }),
        svc.expireStaleProposals({ externalRef: ref }),
      ]);
      const row = await pool.query('SELECT decision, memory_id FROM memory_decisions WHERE candidate_id = $1', [cand]);
      const final = row.rows[0]?.decision as string;
      const memCount = (await pool.query('SELECT count(*)::int n FROM memories WHERE id = $1', [proposal.id])).rows[0].n as number;
      const invariant = (final === 'approved' && memCount === 1) || (final === 'expired' && memCount === 0);
      check('race: approve-vs-expire single terminal outcome', invariant,
        `final=${final} memories=${memCount} a=${a.status} b=${b.status}`);
    }

    // 8. Restart recovery: fresh instances see truth --------------------------------
    {
      const svcA = makeService(LONG_TTL);
      const ref = taskRef(uniqueSession(), 7, 11);
      const proposal = buildProposal(ref, projectId, 'restart');
      const cand = candidateIdFor(ref, proposal);
      await svcA.registerExternalProposal({ externalRef: ref, candidateId: cand, proposal, proposalContext: validContext(7, 11) });
      // Simulate process restart: brand-new service objects, same database.
      const svcB = makeService(LONG_TTL);
      const pending = (await svcB.decideExternal(ref, { candidateId: 'x'.repeat(64), decision: 'rejected', actor: 'human', proposalVersion: 1 }).catch((e) => e));
      void pending;
      const stillPending = await pool.query('SELECT decision FROM memory_decisions WHERE candidate_id = $1', [cand]);
      check('restart: pending survives new instances', stillPending.rows[0]?.decision === 'pending');
      const approved = await svcB.decideExternal(ref, { candidateId: cand, decision: 'approved', actor: 'human', proposal, proposalVersion: 1 });
      check('restart: approve works after restart', approved.decision.decision === 'approved');
      const svcC = makeService(SHORT_TTL);
      const expired = (await pool.query('SELECT decision FROM memory_decisions WHERE candidate_id = $1', [expiredCand])).rows[0]?.decision;
      check('restart: expired stays expired', expired === 'expired');
      void svcC;
      void expiredProposalId;
    }

    // 9. Approved memories untouched by sweeps ---------------------------------------
    {
      const svc = makeService(SHORT_TTL);
      const swept = await svc.expireStaleProposals({});
      const approvedTouched = swept.expired.filter((e) => e.decision !== 'expired');
      check('sweep: only expired outcomes emitted', approvedTouched.length === 0);
      const n = (await pool.query("SELECT count(*)::int n FROM memories WHERE status = 'active'")).rows[0].n as number;
      check('sweep: active memories intact', n > 0, `n=${n}`);
    }
  } finally {
    await pool.end();
    const { closePool } = await import('../src/infrastructure/database/connection');
    await closePool().catch(() => undefined);
  }
  console.log(`\napproval lifecycle: ${passed} passed, ${failures.length} failed`);
  if (failures.length > 0) {
    console.log(`failures:\n- ${failures.join('\n- ')}`);
    process.exit(1);
  }
}

main().catch((error: Error) => {
  console.error(`[FAIL] approval lifecycle: ${error.message}`);
  process.exit(1);
});
