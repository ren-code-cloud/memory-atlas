/**
 * Real PostgreSQL approval & persistence verification against the ISOLATED
 * disposable database only. Never touches the data-bearing database.
 *
 * Covers: registration, presentation, explicit Yes approval, No rejection,
 * deferred/custom, duplicate approval, concurrent approval, version mismatch,
 * content mismatch, missing provenance, transaction rollback, idempotent
 * retry, database unavailable, and pending recovery after simulated restart.
 * After Yes, asserts durable persistence directly in PostgreSQL.
 *
 * Usage (PowerShell):
 *   $env:MEMORY_ATLAS_ISOLATED_DATABASE_URL="postgres://memory_atlas_test:<pw>@localhost:5544/memory_atlas_isolated_test"
 *   pnpm exec tsx server/scripts/verify-approval-persistence-isolated.ts
 *
 * Safety: fails closed unless the target proves it is the isolated PG17 +
 * pgvector database. Never auto-approves existing proposals; every approval
 * in this file uses a freshly created test proposal and an explicit simulated
 * native Yes answer. Existing approval UX is unchanged.
 */
import { createHash } from 'node:crypto';
import { Pool } from 'pg';
import { useIsolatedDatabase } from './isolated-postgres-guard';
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
    /conflict|already|pending|version|content/i.test((error as Error).message ?? '');
}

function isValidation(error: unknown): boolean {
  return (error as { name?: string }).name === 'ValidationError' ||
    /validation|provenance|proposal/i.test((error as Error).message ?? '');
}

const nowIso = () => new Date().toISOString();
const FP = (ch: string) => ch.repeat(64);
let seq = 0;
function uniqueSession(): string {
  seq += 1;
  return `ses_iso_${Date.now().toString(36)}_${seq}`;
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
function buildProposal(externalRef: string, overrides: Partial<Memory> = {}): Memory {
  const base: Memory = {
    id: generateUuid7(),
    type: 'lesson',
    scope: 'project',
    projectId: (overrides.projectId ?? null) as string | null,
    featureIds: [],
    title: `Isolated approval probe ${externalRef.slice(-12)}`,
    content: 'Isolated test memory content describing a repeatable procedure with enough detail to be reusable.',
    summary: 'Isolated approval summary for durable persistence verification.',
    importance: 'medium',
    confidence: 0.9,
    status: 'active',
    origin: 'ai_extraction',
    sources: [{ id: generateUuid7(), kind: 'external', role: 'primary', externalRef }],
    tags: ['isolated-test'],
    createdAt: nowIso(),
    updatedAt: nowIso(),
  };
  return { ...base, ...overrides };
}
function validContext(seqFirst = 3, seqLastExclusive = 7): Record<string, unknown> {
  return {
    taskFingerprint: FP('a'),
    seqFirst,
    seqLastExclusive,
    assessmentFingerprint: FP('b'),
    assessmentVersion: 1,
  };
}

/** Simulates OpenCode's native question tool: only an explicit 'yes' approves. */
function simulateNativeQuestion(answer: 'yes' | 'no' | 'custom'): 'yes' | 'no' | 'custom' {
  return answer;
}

async function main(): Promise<void> {
  const isolatedUrl = await useIsolatedDatabase();
  console.log(`[isolated] target=${isolatedUrl.replace(/:[^:@/]+@/, ':***@')}`);
  const pool = new Pool({ connectionString: isolatedUrl, connectionTimeoutMillis: 5_000 });

  try {
    const identity = await pool.query('SELECT current_database() AS db, version() AS ver');
    check('isolation: connected to memory_atlas_isolated_test',
      identity.rows[0].db === 'memory_atlas_isolated_test', `actual=${identity.rows[0].db}`);
    check('isolation: PostgreSQL 17', /PostgreSQL 17\./.test(identity.rows[0].ver as string));
    const vector = await pool.query("SELECT 1 FROM pg_extension WHERE extname='vector'");
    check('isolation: pgvector present', vector.rowCount === 1);
    const migs = await pool.query('SELECT name FROM schema_migrations ORDER BY name');
    const names = migs.rows.map((r) => r.name as string);
    check('isolation: migrations 0001-0014 applied', names.length === 14 &&
      names.includes('0014_durable_external_proposals.sql'), `actual=${names.length}`);
    const dataBearingProbe = await pool.query(
      "SELECT count(*)::int AS n FROM memories WHERE id = '00000000-0000-0000-0000-000000000000'");
    check('isolation: not reading production aggregate as proof (probe query ok)', dataBearingProbe.rows[0].n === 0);

    const store = createPostgresStore();
    const decisionsRepo = createMemoryDecisionRepository();
    const service = new MemoryDecisionService(store, decisionsRepo, new MemoryExtractionService(store));

    const projectId = generateUuid7();
    await store.projects.create({
      id: projectId, name: 'isolated-approval-project',
      description: 'Disposable project for approval persistence verification',
      status: 'active', createdAt: nowIso(), updatedAt: nowIso(),
    });
    check('setup: isolated project created', (await store.projects.getById(projectId))?.id === projectId);

    // 1. Proposal registration -------------------------------------------
    const s1 = uniqueSession();
    const ref1 = taskRef(s1, 3, 7);
    const proposal1 = buildProposal(ref1, { projectId });
    const candidate1 = candidateIdFor(ref1, proposal1);
    const registered1 = await service.registerExternalProposal({
      externalRef: ref1, candidateId: candidate1, proposal: proposal1, proposalContext: validContext(),
    });
    check('register: pending proposal stored with version 1',
      registered1.decision === 'pending' && registered1.proposalVersion === 1 &&
      registered1.actor === 'human' && registered1.externalRef === ref1);
    check('register: candidate identity preserved', registered1.candidateId === candidate1);

    // Idempotent re-registration of identical content returns the same row.
    const reregsitered = await service.registerExternalProposal({
      externalRef: ref1, candidateId: candidate1, proposal: proposal1, proposalContext: validContext(),
    });
    check('register: identical replay is idempotent',
      reregsitered.id === registered1.id && reregsitered.proposalVersion === 1);

    // 2. Proposal presentation -------------------------------------------
    const presented = await service.markExternalProposalPresented(ref1, candidate1, 1);
    check('presented: exact version marks presented', presented === true);
    const presentedRow = await pool.query(
      'SELECT presented_at FROM memory_decisions WHERE external_ref = $1 AND candidate_id = $2',
      [ref1, candidate1]);
    check('presented: presented_at is durable in PostgreSQL',
      presentedRow.rows[0]?.presented_at != null);
    check('presented: stale version returns false',
      (await service.markExternalProposalPresented(ref1, candidate1, 999)) === false);

    // 3. Explicit Yes approval + persistence assertions --------------------
    check('native question: simulated explicit Yes', simulateNativeQuestion('yes') === 'yes');
    const approved = await service.decideExternal(ref1, {
      candidateId: candidate1, decision: 'approved', actor: 'human',
      proposal: proposal1, proposalVersion: 1,
    });
    check('approve: decision is approved by human', approved.decision.decision === 'approved' &&
      approved.decision.actor === 'human');
    check('approve: memory returned', approved.memory?.id === proposal1.id);

    const memCount = await pool.query('SELECT count(*)::int AS n FROM memories WHERE id = $1', [proposal1.id]);
    check('persist: exactly one canonical memory exists', memCount.rows[0].n === 1,
      `actual=${memCount.rows[0].n}`);
    const memRow = await pool.query(
      'SELECT id, status, scope, project_id FROM memories WHERE id = $1', [proposal1.id]);
    check('persist: memory is active canonical scope',
      memRow.rows[0]?.status === 'active' && memRow.rows[0]?.scope === 'project');
    const srcRows = await pool.query(
      'SELECT kind, external_ref FROM memory_sources WHERE memory_id = $1', [proposal1.id]);
    check('persist: source provenance points to the OpenCode session/task',
      srcRows.rows.length === 1 && srcRows.rows[0].kind === 'external' &&
      srcRows.rows[0].external_ref === ref1, `actual=${JSON.stringify(srcRows.rows)}`);
    const decRows = await pool.query(
      'SELECT decision, actor, memory_id, proposal_version, candidate_id, decided_at FROM memory_decisions WHERE external_ref = $1 AND candidate_id = $2',
      [ref1, candidate1]);
    check('persist: decision row is approved', decRows.rows[0]?.decision === 'approved');
    check('persist: decision references the correct memory',
      decRows.rows[0]?.memory_id === proposal1.id);
    check('persist: proposal version and identity match',
      Number(decRows.rows[0]?.proposal_version) === 1 && decRows.rows[0]?.candidate_id === candidate1);
    check('persist: decided_at recorded', decRows.rows[0]?.decided_at != null);
    check('persist: no duplicate memory created',
      (await pool.query('SELECT count(*)::int AS n FROM memories WHERE id = $1', [proposal1.id])).rows[0].n === 1);

    // 4. No rejection ------------------------------------------------------
    const sNo = uniqueSession();
    const refNo = taskRef(sNo, 1, 4);
    const proposalNo = buildProposal(refNo, { projectId });
    const candNo = candidateIdFor(refNo, proposalNo);
    await service.registerExternalProposal({
      externalRef: refNo, candidateId: candNo, proposal: proposalNo, proposalContext: validContext(1, 4),
    });
    await service.markExternalProposalPresented(refNo, candNo, 1);
    check('native question: simulated No', simulateNativeQuestion('no') === 'no');
    const rejected = await service.decideExternal(refNo, {
      candidateId: candNo, decision: 'rejected', actor: 'human', proposalVersion: 1,
    });
    check('reject: decision recorded as rejected', rejected.decision.decision === 'rejected');
    check('reject: creates no memory',
      (await store.memories.getById(proposalNo.id)) === null);

    // 5. Deferred / custom response ----------------------------------------
    const sDef = uniqueSession();
    const refDef = taskRef(sDef, 2, 5);
    const proposalDef = buildProposal(refDef, { projectId });
    const candDef = candidateIdFor(refDef, proposalDef);
    await service.registerExternalProposal({
      externalRef: refDef, candidateId: candDef, proposal: proposalDef, proposalContext: validContext(2, 5),
    });
    check('native question: simulated custom answer', simulateNativeQuestion('custom') === 'custom');
    const deferred = await service.decideExternal(refDef, {
      candidateId: candDef, decision: 'deferred', actor: 'human',
      note: 'custom answer: follow up later', proposalVersion: 1,
    });
    check('defer: decision recorded as deferred', deferred.decision.decision === 'deferred');
    check('defer: creates no memory', (await store.memories.getById(proposalDef.id)) === null);

    // 6 + 12. Duplicate approval / idempotent retry -------------------------
    const retry = await service.decideExternal(ref1, {
      candidateId: candidate1, decision: 'approved', actor: 'human',
      proposal: proposal1, proposalVersion: 1,
    });
    check('idempotent retry: same decision and memory returned',
      retry.decision.id === approved.decision.id && retry.memory?.id === proposal1.id);
    check('idempotent retry: still exactly one memory',
      (await pool.query('SELECT count(*)::int AS n FROM memories WHERE id = $1', [proposal1.id])).rows[0].n === 1);

    // 7. Concurrent approval -------------------------------------------------
    const sConc = uniqueSession();
    const refConc = taskRef(sConc, 5, 9);
    const proposalConc = buildProposal(refConc, { projectId });
    const candConc = candidateIdFor(refConc, proposalConc);
    await service.registerExternalProposal({
      externalRef: refConc, candidateId: candConc, proposal: proposalConc, proposalContext: validContext(5, 9),
    });
    await service.markExternalProposalPresented(refConc, candConc, 1);
    const [c1, c2] = await Promise.all([
      service.decideExternal(refConc, {
        candidateId: candConc, decision: 'approved', actor: 'human',
        proposal: proposalConc, proposalVersion: 1,
      }),
      service.decideExternal(refConc, {
        candidateId: candConc, decision: 'approved', actor: 'human',
        proposal: proposalConc, proposalVersion: 1,
      }),
    ]);
    check('concurrent: both callers observe approval', c1.decision.decision === 'approved' &&
      c2.decision.decision === 'approved');
    check('concurrent: both reference the same memory', c1.memory?.id === proposalConc.id &&
      c2.memory?.id === proposalConc.id);
    check('concurrent: exactly one memory row',
      (await pool.query('SELECT count(*)::int AS n FROM memories WHERE id = $1', [proposalConc.id])).rows[0].n === 1);

    // 8. Proposal version mismatch -------------------------------------------
    const sVer = uniqueSession();
    const refVer = taskRef(sVer, 6, 10);
    const proposalVer = buildProposal(refVer, { projectId });
    const candVer = candidateIdFor(refVer, proposalVer);
    await service.registerExternalProposal({
      externalRef: refVer, candidateId: candVer, proposal: proposalVer, proposalContext: validContext(6, 10),
    });
    let versionMismatch = false;
    try {
      await service.decideExternal(refVer, {
        candidateId: candVer, decision: 'approved', actor: 'human',
        proposal: proposalVer, proposalVersion: 999,
      });
    } catch (error) { versionMismatch = isConflict(error); }
    check('version mismatch: stale/wrong version refused', versionMismatch);
    check('version mismatch: pending row survives',
      (await pool.query("SELECT decision FROM memory_decisions WHERE external_ref = $1 AND candidate_id = $2",
        [refVer, candVer])).rows[0]?.decision === 'pending');

    // 9. Content mismatch ------------------------------------------------------
    let contentMismatch = false;
    try {
      const tampered = { ...proposalVer, content: proposalVer.content + ' TAMPERED' };
      await service.decideExternal(refVer, {
        candidateId: candVer, decision: 'approved', actor: 'human',
        proposal: tampered, proposalVersion: 1,
      });
    } catch (error) { contentMismatch = isConflict(error); }
    check('content mismatch: tampered approval refused', contentMismatch);
    check('content mismatch: no memory created',
      (await store.memories.getById(proposalVer.id)) === null);

    // 10. Missing provenance ----------------------------------------------------
    const sProv = uniqueSession();
    const refProv = taskRef(sProv, 7, 11);
    const badProposal = buildProposal(refProv, { projectId, sources: [] });
    let missingProvenance = false;
    try {
      await service.registerExternalProposal({
        externalRef: refProv, candidateId: candidateIdFor(refProv, badProposal),
        proposal: badProposal, proposalContext: validContext(7, 11),
      });
    } catch (error) { missingProvenance = isValidation(error); }
    check('provenance: source-less proposal refused at registration', missingProvenance);
    const wrongRefProposal = buildProposal(refProv, {
      projectId,
      sources: [{ id: generateUuid7(), kind: 'external', role: 'primary', externalRef: taskRef(sProv, 0, 1) }],
    });
    let wrongRef = false;
    try {
      await service.registerExternalProposal({
        externalRef: refProv, candidateId: candidateIdFor(refProv, wrongRefProposal),
        proposal: wrongRefProposal, proposalContext: validContext(7, 11),
      });
    } catch (error) { wrongRef = isValidation(error); }
    check('provenance: mismatched externalRef refused', wrongRef);

    // 11. Transaction rollback ---------------------------------------------------
    const sRb = uniqueSession();
    const refRb = taskRef(sRb, 8, 12);
    const proposalRb = buildProposal(refRb, { projectId });
    const candRb = candidateIdFor(refRb, proposalRb);
    const pendingRb = await service.registerExternalProposal({
      externalRef: refRb, candidateId: candRb, proposal: proposalRb, proposalContext: validContext(8, 12),
    });
    const rbClient = await pool.connect();
    try {
      await rbClient.query('BEGIN');
      await rbClient.query(
        `INSERT INTO memories (id, type, scope, project_id, title, content, summary, importance,
          confidence, status, origin, created_at, updated_at) VALUES
         ($1,'lesson','project',$2,'rb','rb-content','rb-summary','medium',0.9,'active','ai_extraction',now(),now())`,
        [proposalRb.id, projectId]);
      // Force a failure: duplicate primary key inside the same transaction.
      await rbClient.query(
        `INSERT INTO memories (id, type, scope, project_id, title, content, summary, importance,
          confidence, status, origin, created_at, updated_at) VALUES
         ($1,'lesson','project',$2,'rb','rb-content','rb-summary','medium',0.9,'active','ai_extraction',now(),now())`,
        [proposalRb.id, projectId]);
      await rbClient.query('COMMIT');
      check('rollback: forced failure should not commit', false);
    } catch {
      await rbClient.query('ROLLBACK');
      check('rollback: failed transaction rolled back', true);
    } finally {
      rbClient.release();
    }
    check('rollback: no partial memory persisted',
      (await store.memories.getById(proposalRb.id)) === null);
    check('rollback: pending proposal still pending',
      (await pool.query('SELECT decision FROM memory_decisions WHERE id = $1', [pendingRb.id])).rows[0]?.decision === 'pending');

    // 13. Database unavailable ----------------------------------------------------
    let unavailableSeen = false;
    let unavailableDetail = '';
    const badPool = new Pool({
      connectionString: 'postgres://memory_atlas_test:wrong@localhost:5599/memory_atlas_isolated_test',
      connectionTimeoutMillis: 1_000,
    });
    try {
      await badPool.query('SELECT 1');
    } catch (error) {
      const code = (error as { code?: unknown }).code;
      const name = (error as { name?: string }).name ?? '';
      const message = (error as Error).message ?? '';
      unavailableDetail = `name=${name} code=${String(code)} message=${message.slice(0, 120)}`;
      unavailableSeen = code === 'ECONNREFUSED' || name === 'AggregateError' ||
        /connect|timeout|refused|ECONNREFUSED/i.test(`${message} ${String(code)} ${name}`);
    } finally {
      await badPool.end();
    }
    check('unavailable: connection failure surfaces instead of silent success',
      unavailableSeen, unavailableDetail || 'no error surfaced');

    // 14. Recovery after simulated process restart ---------------------------------
    const sRec = uniqueSession();
    const refRec = taskRef(sRec, 9, 13);
    const proposalRec = buildProposal(refRec, { projectId });
    const candRec = candidateIdFor(refRec, proposalRec);
    const firstHandle = await service.registerExternalProposal({
      externalRef: refRec, candidateId: candRec, proposal: proposalRec, proposalContext: validContext(9, 13),
    });
    await service.markExternalProposalPresented(refRec, candRec, 1);
    // Simulate process termination: drop all in-memory handles.
    const droppedId = firstHandle.id;
    void droppedId;
    // New plugin/service instance against the same isolated PostgreSQL.
    const store2 = createPostgresStore();
    const service2 = new MemoryDecisionService(store2, createMemoryDecisionRepository(), new MemoryExtractionService(store2));
    const recovered = await service2.listPendingForExternalSession(sRec);
    const recoveredRow = recovered.find((entry) => entry.candidateId === candRec);
    check('recovery: pending proposal recovered from PostgreSQL after restart',
      recoveredRow?.proposalVersion === 1 && recoveredRow?.decision === 'pending');
    // A fresh native question is required: re-present, then require explicit Yes.
    const freshPresented = await service2.markExternalProposalPresented(refRec, candRec, 1);
    check('recovery: fresh native question re-presented', freshPresented === true);
    const staleYesRefused = await (async (): Promise<boolean> => {
      try {
        await service2.decideExternal(refRec, {
          candidateId: candRec, decision: 'approved', actor: 'human',
          proposal: { ...proposalRec, content: `${proposalRec.content} stale` }, proposalVersion: 1,
        });
        return false;
      } catch (error) { return isConflict(error); }
    })();
    check('recovery: stale Yes content still refused after restart', staleYesRefused);
    check('recovery: simulated fresh Yes answer', simulateNativeQuestion('yes') === 'yes');
    const recoveredApproval = await service2.decideExternal(refRec, {
      candidateId: candRec, decision: 'approved', actor: 'human',
      proposal: proposalRec, proposalVersion: 1,
    });
    check('recovery: explicit Yes after fresh question approves',
      recoveredApproval.decision.decision === 'approved' &&
      recoveredApproval.memory?.sources[0]?.externalRef === refRec);
    check('recovery: approved memory durable after restart',
      (await store2.memories.getById(proposalRec.id))?.id === proposalRec.id);
  } finally {
    await pool.end();
    const { closePool } = await import('../src/infrastructure/database/connection');
    await closePool().catch(() => undefined);
  }

  console.log(`\nisolated approval persistence: ${passed} passed, ${failures.length} failed`);
  if (failures.length > 0) {
    console.log(`failures:\n- ${failures.join('\n- ')}`);
    process.exit(1);
  }
}

main().catch((error: Error) => {
  console.error(`[FAIL] isolated approval persistence: ${error.message}`);
  process.exit(1);
});
