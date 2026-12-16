/**
 * Deterministic semantic retrieval evaluation.
 *
 * Seeds 14 approved Memories across 2 projects + globals (including a
 * superseded pair member, one invalidated, one archived, and an
 * identical-text duplicate pair), indexes them with EMBEDDING_PROVIDER=mock
 * (deterministic, network-free), and runs 12 queries whose classes cover:
 * exact wording, semantic rewording, unrelated queries, project/scope/tag/type
 * filtering, SQL-pushdown-before-LIMIT proofs, lifecycle defaults and explicit
 * opt-ins, idempotency, duplicate prevention, provider failure, and model
 * identity pinning.
 *
 * Reports Recall@1 / Recall@3 / Recall@5 over the ranked query set.
 * Requires: docker compose up + migrations applied.
 * Run: pnpm run test:retrieval
 */
import type { FeatureId, Memory, Project } from '../../src/domain';
import { normalizeTag } from '../../src/domain';
import { closePool, getConfig, getPool } from '../src/infrastructure/database/connection';
import { createMemoryEmbeddingRepository, createPostgresStore } from '../src/infrastructure/database/repositories';
import { generateUuid7 } from '../src/infrastructure/uuid7';
import { EmbeddingProviderError } from '../src/application/errors';
import { MemoryEmbeddingService } from '../src/application/services/memoryEmbeddingService';
import { MemoryExtractionService } from '../src/application/services/memoryExtractionService';
import {
  MemoryRetrievalService,
  type MemorySearchOutcome,
} from '../src/application/services/memoryRetrievalService';
import { MOCK_EMBEDDING_MODEL, MockEmbeddingProvider } from '../src/infrastructure/llm/mockEmbeddingProvider';
import type { EmbeddingPort, EmbeddingResult } from '../src/application/ports';

const failures: string[] = [];

function check(label: string, ok: boolean, detail?: string): void {
  console.log(`[${ok ? 'PASS' : 'FAIL'} ${label.padEnd(52)}]${!ok && detail ? ` — ${detail}` : ''}`);
  if (!ok) failures.push(label);
}

function iso(minutesOffset = 0): string {
  return new Date(Date.now() + minutesOffset * 60_000).toISOString();
}

/** Test double: identical deterministic vectors under a DIFFERENT model identity. */
class AltModelProvider implements EmbeddingPort {
  readonly identity = { provider: 'mock', model: 'mock-alt-model-v1' };
  constructor(private readonly inner = new MockEmbeddingProvider()) {}
  embed(request: Parameters<EmbeddingPort['embed']>[0]): Promise<EmbeddingResult> {
    return this.inner.embed(request);
  }
}

/** Fault-injection double for failure-model proofs. */
class ExplodingEmbeddingProvider implements EmbeddingPort {
  readonly identity = { provider: 'mock', model: MOCK_EMBEDDING_MODEL };
  async embed(): Promise<EmbeddingResult> {
    throw new EmbeddingProviderError('unavailable', 'embedding provider down (fault injection)', 'mock');
  }
}

interface SeededSpec {
  key: string;
  projectId: string | null;
  scope: Memory['scope'];
  type: Memory['type'];
  title: string;
  summary: string;
  tags: string[];
}

async function main(): Promise<void> {
  getConfig();
  const store = createPostgresStore();
  const embeddingsRepo = createMemoryEmbeddingRepository();
  const extraction = new MemoryExtractionService(store);
  const indexer = new MemoryEmbeddingService(store, embeddingsRepo, new MockEmbeddingProvider());
  const retrieval = new MemoryRetrievalService(store, embeddingsRepo, new MockEmbeddingProvider());

  // ---------------------------------------------------------------------------
  // Dataset: 14 approved memories. Vocabulary is deliberately
  // distinctive so the deterministic lexical mock yields stable rankings even
  // alongside the pre-existing development corpus.
  // ---------------------------------------------------------------------------
  const projectA: Project = {
    id: generateUuid7(), name: `Eval-Kestrel-${Date.now()}`, status: 'active',
    createdAt: iso(), updatedAt: iso(),
  };
  const projectB: Project = {
    id: generateUuid7(), name: `Eval-Meridian-${Date.now()}`, status: 'active',
    createdAt: iso(), updatedAt: iso(),
  };
  await store.projects.create(projectA);
  await store.projects.create(projectB);

  const specs: SeededSpec[] = [
    // --- Project Kestrel (A) ---
    { key: 'm1', projectId: projectA.id, scope: 'project', type: 'decision',
      title: 'Adopt the Kestrel React frontend stack',
      summary: 'All Atlas Core UI work standardizes on the Kestrel React TypeScript frontend stack.',
      tags: ['Frontend', 'Kestrel'] },
    { key: 'm3', projectId: projectA.id, scope: 'project', type: 'problem',
      title: 'Import wizard crashes on large uploads',
      summary: 'Files larger than fifty megabytes crash the Kestrel import wizard during upload processing.',
      tags: ['Import', 'Bug'] },
    { key: 'm5', projectId: projectA.id, scope: 'project', type: 'problem',
      title: 'Import wizard crashes on large uploads',
      summary: 'Files larger than fifty megabytes crash the Kestrel import wizard during upload processing.',
      tags: ['Import', 'Duplicate'] },
    { key: 'm4', projectId: projectA.id, scope: 'project', type: 'solution',
      title: 'Stream large imports in chunks',
      summary: 'The import pipeline streams uploaded files as bounded chunks instead of full-file buffering.',
      tags: ['Import', 'Performance'] },
    { key: 'm6', projectId: projectA.id, scope: 'project', type: 'root_cause',
      title: 'Full-file buffering caused the import crashes',
      summary: 'Memory exhaustion from buffering entire uploads was the root cause of the Kestrel import failures.',
      tags: ['Import', 'Memory'] },
    { key: 'm8', projectId: projectA.id, scope: 'project', type: 'constraint',
      title: 'User data must remain in EU regions',
      summary: 'GDPR requires all personal Kestrel user data to stay inside European hosting regions.',
      tags: ['Compliance', 'Privacy'] },
    { key: 'm11', projectId: projectA.id, scope: 'project', type: 'unresolved_work',
      title: 'Settings page translation deferred',
      summary: 'Internationalization support for the Kestrel settings page remains an open follow-up item.',
      tags: ['I18n', 'Frontend'] },
    { key: 'm12', projectId: projectA.id, scope: 'project', type: 'decision',
      title: 'Ship settings page internationalization next release',
      summary: 'Settings page translation ships using the i18n bundle pipeline in the next Kestrel release.',
      tags: ['I18n', 'Release'] },
    // --- Project Meridian (B) ---
    { key: 'm2', projectId: projectB.id, scope: 'project', type: 'decision',
      title: 'Centralize authorization in the Meridian RBAC service',
      summary: 'Meridian checks role-based access centrally instead of scattering per-service permission logic.',
      tags: ['RBAC', 'Security'] },
    { key: 'm7', projectId: projectB.id, scope: 'project', type: 'requirement',
      title: 'Destructive actions require audit trails',
      summary: 'Every destructive Meridian administrative action must record a complete audit trail entry.',
      tags: ['Audit', 'Compliance'] },
    { key: 'm10', projectId: projectB.id, scope: 'project', type: 'technical_knowledge',
      title: 'Realtime dashboards use WebSocket connections',
      summary: 'Live Meridian dashboard updates are delivered over WebSocket connections with reconnect handling.',
      tags: ['Realtime', 'Websocket'] },
    // --- Globals ---
    { key: 'g1', projectId: null, scope: 'global', type: 'lesson',
      title: 'Cache expensive report queries',
      summary: 'Cache expensive Meridian report queries with a short TTL to cut repeated dashboard latency.',
      tags: ['Performance', 'Database'] },
    { key: 'm13', projectId: null, scope: 'global', type: 'lesson',
      title: 'Always back up before destructive migrations',
      summary: 'Take a verified database backup before running any destructive schema migration or reset.',
      tags: ['Database', 'Ops'] },
    { key: 'm14', projectId: null, scope: 'global', type: 'decision',
      title: 'Local-first offline operation is a core principle',
      summary: 'The product remains fully usable offline without cloud dependencies as a founding principle.',
      tags: ['Architecture', 'Privacy'] },
  ];

  const seeded = new Map<string, Memory>();
  let seededCount = 0;
  for (const spec of specs) {
    const memory = await extraction.extract({
      id: generateUuid7(),
      type: spec.type,
      scope: spec.scope,
      projectId: spec.projectId,
      featureIds: [] as FeatureId[],
      title: spec.title,
      content: `${spec.summary} Recorded as durable knowledge for the Memory Atlas evaluation.`,
      summary: spec.summary,
      importance: 'medium',
      confidence: 0.9,
      status: 'active',
      origin: 'human',
      tags: spec.tags,
      corpus: 'fixture',
      sources: [{ id: generateUuid7(), kind: 'human_entry', role: 'primary' }],
      createdAt: iso(),
      updatedAt: iso(),
    });
    seeded.set(spec.key, memory);
    seededCount += 1;
  }
  check('dataset seeded 14 approved memories', seededCount === 14);

  // Index everything for the primary representation (before lifecycle moves:
  // vectors persist for superseded/invalidated/archived rows; retrieval
  // filters by live status at query time).
  for (const spec of specs) {
    await indexer.indexMemory(seeded.get(spec.key)!.id);
  }

  // Flip lifecycle states through the domain path:
  // m11 -> superseded (via supersedence from successor m12), m13 -> invalidated,
  // m14 -> archived.
  const supersedenceRelationship = {
    id: generateUuid7(),
    type: 'supersedes' as const,
    sourceMemoryId: seeded.get('m12')!.id,
    targetMemoryId: seeded.get('m11')!.id,
    origin: 'human' as const,
    confidence: 1,
    createdAt: iso(),
  };
  await store.supersedence.applySupersedence(
    supersedenceRelationship, seeded.get('m11')!.id,
  );
  await store.memories.setLifecycleStatus(seeded.get('m13')!.id, 'invalidated');
  await store.memories.setLifecycleStatus(seeded.get('m14')!.id, 'archived');

  const idOf = (key: string): string => seeded.get(key)!.id;

  // ---------------------------------------------------------------------------
  // Ranked evaluation queries (12 total; 9 contribute to Recall@k).
  // ---------------------------------------------------------------------------
  interface RankedQuery {
    name: string;
    class: string;
    request: Parameters<MemoryRetrievalService['search']>[0];
    targets: string[];
  }

  const rankedQueries: RankedQuery[] = [
    { name: 'Q01', class: 'exact-wording', request: { query: 'Kestrel React frontend stack' }, targets: [idOf('m1')] },
    { name: 'Q02', class: 'exact-wording', request: { query: 'Meridian RBAC authorization service' }, targets: [idOf('m2')] },
    { name: 'Q03', class: 'semantic-rewording', request: { query: 'Why do big file uploads keep failing?' }, targets: [idOf('m3'), idOf('m5'), idOf('m6')] },
    { name: 'Q04', class: 'semantic-rewording', request: { query: 'Which UI technology did Atlas Core pick?' }, targets: [idOf('m1')] },
    { name: 'Q05', class: 'project-filtered', request: { query: 'Kestrel React frontend stack', projectId: projectA.id }, targets: [idOf('m1')] },
    { name: 'Q06', class: 'scope-global', request: { query: 'Cache expensive Meridian queries to cut dashboard latency', scope: 'global' }, targets: [idOf('g1')] },
    { name: 'Q07', class: 'tag-filtered', request: { query: 'import pipeline behavior', tag: 'IMPORT' }, targets: [idOf('m3'), idOf('m4'), idOf('m5')] },
    { name: 'Q08', class: 'type-filtered', request: { query: 'fix crashing uploads imports', type: 'solution' }, targets: [idOf('m4')] },
    { name: 'Q09', class: 'lifecycle-default', request: { query: 'settings page translation internationalization' }, targets: [idOf('m12')] },
  ];
  // Non-recall queries (structural/filter proofs) complete the set of 12.
  const extraQueries: Array<{ name: string; request: Parameters<MemoryRetrievalService['search']>[0] }> = [
    { name: 'Q10', request: { query: 'Who won the football world cup final last year?' } },
    { name: 'Q11', request: { query: 'Kestrel React frontend stack', projectId: projectB.id } },
    { name: 'Q12', request: { query: 'settings page translation internationalization', statuses: ['superseded'] } },
  ];

  const outcomes = new Map<string, MemorySearchOutcome>();
  let defaultStatusInvariantHeld = true;

  for (const ranked of [...rankedQueries, ...extraQueries]) {
    const outcome = await retrieval.search({ ...ranked.request, corpus: 'fixture' });
    outcomes.set(ranked.name, outcome);
    if (ranked.request.statuses === undefined) {
      const clean = outcome.results.every((result) => result.memory.status === 'active');
      if (!clean) defaultStatusInvariantHeld = false;
    }
  }

  check('default searches NEVER leak superseded/invalidated/archived rows', defaultStatusInvariantHeld);

  // Recall@k aggregation.
  const depthHits = { 1: 0, 3: 0, 5: 0 } as Record<1 | 3 | 5, number>;
  for (const ranked of rankedQueries) {
    const outcome = outcomes.get(ranked.name)!;
    for (const depth of [1, 3, 5] as const) {
      const topIds = outcome.results.slice(0, depth).map((r) => r.memory.id);
      if (ranked.targets.some((target) => topIds.includes(target))) depthHits[depth] += 1;
    }
  }
  const total = rankedQueries.length;
  const pct = (hits: number): string => `${hits}/${total} (${Math.round((hits / total) * 100)}%)`;
  console.log(`\nRecall@1: ${pct(depthHits[1])}`);
  console.log(`Recall@3: ${pct(depthHits[3])}`);
  console.log(`Recall@5: ${pct(depthHits[5])}\n`);
  check('Recall@1 >= 7/9', depthHits[1] >= 7, `${depthHits[1]}/9`);
  check('Recall@3 >= 8/9 overall', depthHits[3] >= 8, `${depthHits[3]}/9`);
  check('Recall@5 is perfect', depthHits[5] === total, `${depthHits[5]}/${total}`);

  // --- Per-query structural assertions ---------------------------------------
  const q05 = outcomes.get('Q05')!;
  check('Q05 project filter: every result belongs to project A',
    q05.results.length > 0 && q05.results.every((r) => r.memory.projectId === projectA.id));

  const q06 = outcomes.get('Q06')!;
  check('Q06 scope filter: every result is global',
    q06.results.length > 0 && q06.results.every((r) => r.memory.scope === 'global'));

  const q07 = outcomes.get('Q07')!;
  check('Q07 tag filter (raw case normalized): only import-tagged rows',
    q07.results.length > 0 &&
    q07.results.every((r) => r.memory.tags.includes(normalizeTag('Import'))));

  const q08 = outcomes.get('Q08')!;
  check('Q08 type filter: only solutions returned',
    q08.results.length > 0 && q08.results.every((r) => r.memory.type === 'solution'));

  const q10 = outcomes.get('Q10')!;
  check('Q10 unrelated query stays below 0.5 similarity ceiling',
    q10.results.length > 0 && Math.max(...q10.results.map((r) => r.similarity)) < 0.5);

  const q11 = outcomes.get('Q11')!;
  // Pushdown-before-LIMIT proof: the unfiltered query surfaces foreign
  // (project A) rows that score HIGHER than anything inside project B. If
  // filtering happened after LIMIT, those foreign rows would occupy the
  // filtered result page; they must not appear.
    const unfilteredForQ11 = await retrieval.search({ query: 'Kestrel React frontend stack', corpus: 'fixture' });
  check('Q11 pushdown-before-LIMIT: higher-scoring foreign rows are excluded by SQL before LIMIT',
    q11.results.length > 0 &&
    q11.results.every((r) => r.memory.projectId === projectB.id) &&
    Math.max(...unfilteredForQ11.results.map((r) => r.similarity)) >
      Math.max(...q11.results.map((r) => r.similarity)));

  const q09 = outcomes.get('Q09')!;
  check('Q09 default search hides superseded predecessor (m11)',
    !q09.results.some((r) => r.memory.id === idOf('m11')));
  const q12 = outcomes.get('Q12')!;
  check('Q12 explicit statuses=[superseded]: history retrievable, actives excluded',
    q12.results.some((r) => r.memory.id === idOf('m11')) &&
    q12.results.every((r) => r.memory.status === 'superseded'));

  {
    const invalidatedProbe = await retrieval.search({
      query: 'verified database backup before destructive migration reset', corpus: 'fixture',
    });
    const archivedOptIn = await retrieval.search({
      query: 'local-first offline operation core principle', statuses: ['archived'], corpus: 'fixture',
    });
    check('invalidated memory absent from default search',
      !invalidatedProbe.results.some((r) => r.memory.id === idOf('m13')));
    check('archived memory absent by default, retrievable with explicit statuses',
      !(await retrieval.search({ query: 'local-first offline operation core principle', corpus: 'fixture' }))
        .results.some((r) => r.memory.id === idOf('m14')) &&
      archivedOptIn.results.some((r) => r.memory.id === idOf('m14')));
  }

  // --- Duplicate-text determinism ---------------------------------------------
  // m3/m5 are duplicate-ISH: identical title/summary, differing tags — so their
  // embeddings differ slightly by design (tags are part of the approved text).
  {
    const duplicateProbe = await retrieval.search({
      query: 'Import wizard crashes on large uploads', projectId: projectA.id, corpus: 'fixture',
    });
    const secondProbe = await retrieval.search({
      query: 'Import wizard crashes on large uploads', projectId: projectA.id, corpus: 'fixture',
    });
    const dupIds = duplicateProbe.results.map((r) => r.memory.id);
    const m3Idx = dupIds.indexOf(idOf('m3'));
    const m5Idx = dupIds.indexOf(idOf('m5'));
    const sims = [m3Idx, m5Idx].map((i) => i === -1 ? Number.NaN : duplicateProbe.results[i].similarity);
    check('near-duplicate memories both retrievable at rank 1-2',
      dupIds.length >= 2 && new Set([m3Idx, m5Idx]).size === 2 &&
      Math.max(m3Idx, m5Idx) <= 1, `idx=${m3Idx},${m5Idx}`);
    check('near-duplicate embeddings score nearly identically (< 0.02 apart)',
      Math.abs(sims[0] - sims[1]) < 0.02, `${sims[0]} vs ${sims[1]}`);
    check('duplicate ordering is deterministic across repeated searches (total tie-break)',
      JSON.stringify(duplicateProbe.results.map((r) => r.memory.id)) ===
      JSON.stringify(secondProbe.results.map((r) => r.memory.id)));
  }

  // --- Idempotency: repeat indexing changes nothing ----------------------------
  {
    const before = await getPool().query<{ count: string }>(
      'SELECT count(*)::text AS count FROM memory_embeddings WHERE memory_id = $1', [idOf('m1')]);
    const outcome = await indexer.indexMemory(idOf('m1'));
    const after = await getPool().query<{ count: string }>(
      'SELECT count(*)::text AS count FROM memory_embeddings WHERE memory_id = $1', [idOf('m1')]);
    check('double-index keeps a single row (status current)',
      outcome.status === 'current' && before.rows[0].count === after.rows[0].count);

    const firstRun = await retrieval.search({ query: 'Kestrel React frontend stack', corpus: 'fixture' });
    const secondRun = await retrieval.search({ query: 'Kestrel React frontend stack', corpus: 'fixture' });
    check('repeated searches are byte-stable (same ids, scores, order)',
      JSON.stringify(firstRun.results.map((r) => [r.memory.id, r.similarity])) ===
      JSON.stringify(secondRun.results.map((r) => [r.memory.id, r.similarity])));
  }

  // --- Provider failure: canonical memory untouched, no fabricated results -----
  {
    const fragileIndexer = new MemoryEmbeddingService(store, embeddingsRepo, new ExplodingEmbeddingProvider());
    const fragileRetrieval = new MemoryRetrievalService(store, embeddingsRepo, new ExplodingEmbeddingProvider());
    // Force the refresh path (a current row would short-circuit before the
    // provider is ever consulted — that IS the idempotency guarantee).
    await getPool().query(
      "UPDATE memory_embeddings SET input_hash = 'forced-stale' WHERE memory_id = $1", [idOf('m1')]);
    let indexedFailedCleanly = false;
    try {
      await fragileIndexer.indexMemory(idOf('m1'));
    } catch (error) {
      indexedFailedCleanly = error instanceof EmbeddingProviderError && error.kind === 'unavailable';
    }
    const survivor = await store.memories.getById(idOf('m1'));
    check('indexing provider failure surfaces as controlled unavailable error', indexedFailedCleanly);
    check('canonical memory survives provider failure unchanged',
      survivor !== null && survivor.status === 'active');
    // Restore a healthy derived state for subsequent checks/runs.
    await indexer.indexMemory(idOf('m1'));

    let searchedFailedCleanly = false;
    try {
      await fragileRetrieval.search({ query: 'Kestrel React frontend stack', corpus: 'fixture' });
    } catch (error) {
      searchedFailedCleanly = error instanceof EmbeddingProviderError && error.kind === 'unavailable';
    }
    check('search provider failure raises instead of fabricating results', searchedFailedCleanly);
  }

  // --- Model identity: coexistence + strict pinning -----------------------------
  {
    const altIndexer = new MemoryEmbeddingService(store, embeddingsRepo, new AltModelProvider());
    const altRetrieval = new MemoryRetrievalService(store, embeddingsRepo, new AltModelProvider());
    // Alt-model identity persists across eval runs in this dev database, so
    // assert DELTA behavior rather than absolute counts.
    const statsBefore = await embeddingsRepo.getStats({ provider: 'mock', model: 'mock-alt-model-v1' });
    await altIndexer.indexMemory(idOf('m1'));
    await altIndexer.indexMemory(idOf('m2'));

    const primary = await retrieval.search({ query: 'Kestrel React frontend stack', corpus: 'fixture' });
    check('primary model search returns only primary-model representations',
      primary.results.length > 0 && primary.results.every((r) => r.embedding.model === MOCK_EMBEDDING_MODEL));

    const alt = await altRetrieval.search({ query: 'Kestrel React frontend stack', corpus: 'fixture' });
    check('alt-model search pins the alt model exclusively',
      alt.results.length > 0 && alt.results.every((r) => r.embedding.model === 'mock-alt-model-v1'));

    const statsAfter = await embeddingsRepo.getStats({ provider: 'mock', model: 'mock-alt-model-v1' });
    check('model coexistence visible in stats without cross-contamination',
      statsAfter.embeddedMemories === statsBefore.embeddedMemories + 2,
      `${statsBefore.embeddedMemories} -> ${statsAfter.embeddedMemories}`);
  }

  console.log(failures.length === 0 ? '\nRETRIEVAL EVALUATION: ALL PASS'
    : `\nRETRIEVAL EVALUATION: ${failures.length} FAILURE(S)`);
  if (failures.length > 0) process.exitCode = 1;
}

main()
  .catch((error: Error) => {
    console.error(`Retrieval evaluation crashed: ${error.message}`);
    process.exitCode = 1;
  })
  .finally(() => closePool());
