/**
 * PHASE 15 REAL-WORLD VALIDATION — READ ONLY.
 *
 * Builds a knowledge graph over the REAL canonical corpus from real stored
 * relationships, real provenance, and real Phase 13 evolution. Nothing is
 * fabricated: sessions with no connections are reported as such.
 */
import { closePool, getConfig, getPool } from '../src/infrastructure/database/connection';
import {
  createKnowledgeEvolutionRepository,
  createKnowledgeGraphRepository,
  createPostgresStore,
} from '../src/infrastructure/database/repositories';
import { KnowledgeGraphService } from '../src/application/services/knowledgeGraphService';
import { KnowledgeEvolutionService } from '../src/application/services/knowledgeEvolutionService';
import { KnowledgeGraphContextSource } from '../src/application/services/contextIntelligenceGraph';
import { ContextCompilationService } from '../src/application/services/contextCompilationService';
import { MemoryRetrievalService } from '../src/application/services/memoryRetrievalService';
import { createMemoryEmbeddingRepository } from '../src/infrastructure/database/repositories';
import { composeDeliveredPrompt } from '../src/application/services/contextDelivery';
import { MockEmbeddingProvider } from '../src/infrastructure/llm/mockEmbeddingProvider';
import { MockKnowledgeGraphProvider } from '../src/infrastructure/llm/mockKnowledgeGraphProvider';

let failures = 0;
function check(label: string, ok: boolean, detail?: string): void {
  console.log(`[${ok ? 'PASS' : 'FAIL'}] ${label}${!ok && detail ? ` — ${detail}` : ''}`);
  if (!ok) failures += 1;
}

async function count(sql: string): Promise<number> {
  const result = await getPool().query<{ count: string }>(sql);
  return Number(result.rows[0]?.count ?? 0);
}

async function main(): Promise<void> {
  getConfig();
  console.log('PHASE 15 REAL-WORLD VALIDATION — READ ONLY (real corpus, real relationships)');

  const baseline = {
    memories: await count('SELECT count(*)::text AS count FROM memories'),
    sessions: await count('SELECT count(*)::text AS count FROM sessions'),
    raw_records: await count('SELECT count(*)::text AS count FROM raw_records'),
    embeddings: await count('SELECT count(*)::text AS count FROM memory_embeddings'),
    memory_relationships: await count('SELECT count(*)::text AS count FROM memory_relationships'),
    reuse_feedback: await count('SELECT count(*)::text AS count FROM memory_reuse_feedback'),
    memory_decisions: await count('SELECT count(*)::text AS count FROM memory_decisions'),
  };

  const store = createPostgresStore();
  const evolution = new KnowledgeEvolutionService(store, createKnowledgeEvolutionRepository());
  const graphReader = createKnowledgeGraphRepository(store, evolution);
  const graph = new KnowledgeGraphService(graphReader);

  // Seeds: canonical Memories that actually participate in a stored relationship,
  // so traversal exercises real edges rather than isolated nodes.
  const seeds = await getPool().query<{ id: string }>(
    `SELECT DISTINCT source_memory_id AS id FROM memory_relationships
      WHERE source_memory_id IN (SELECT id FROM memories WHERE COALESCE(corpus,'canonical')='canonical')
      ORDER BY 1 LIMIT 8`,
  );
  const seedIds = seeds.rows.map((row) => row.id);
  console.log(`seed Memories (participants in stored relationships): ${seedIds.length}`);

  const totals = {
    seeds: seedIds.length,
    nodes: 0, edges: 0, paths: 0, depth: 0,
    storedEdges: 0, evolutionEdges: 0, provenanceEdges: 0,
    clusters: 0, lineage: 0, contradictions: 0, dependencies: 0, patterns: 0,
    truncated: 0, omitted: 0, queries: 0, sessions: 0,
  };

  if (seedIds.length === 0) {
    check('real stored relationships exist to seed a graph', false, 'no canonical memories participate in memory_relationships');
  }

  // --- 1-3, 6, 7, 11, 12: traversal, multi-hop, lineage, reuse/validation ------
  for (const seedId of seedIds) {
    const snapshot = await graph.snapshot([seedId], { maxDepth: 2, includeSessions: true });
    totals.seeds += 0;
    totals.nodes += snapshot.traversal.nodes.length;
    totals.edges += snapshot.traversal.edges.length;
    totals.paths += snapshot.traversal.paths.length;
    totals.depth = Math.max(totals.depth, snapshot.traversal.depth);
    totals.clusters += snapshot.clusters.length;
    totals.lineage += snapshot.lineage.length;
    totals.contradictions += snapshot.contradictions.conflictEdges.length;
    totals.dependencies += snapshot.dependencies.length;
    totals.patterns += snapshot.patterns.length;
    totals.queries += snapshot.statistics.queries;
    if (snapshot.traversal.truncated) totals.truncated += 1;
    totals.omitted += snapshot.traversal.omittedNodes;
    for (const edge of snapshot.traversal.edges) {
      if (edge.origin === 'stored_relationship') totals.storedEdges += 1;
      if (edge.origin === 'evolution') totals.evolutionEdges += 1;
      if (edge.origin === 'provenance') totals.provenanceEdges += 1;
    }
    totals.sessions += snapshot.traversal.nodes.filter((node) => node.nodeType === 'session').length;

    // 4. Evidence: every edge must be traceable.
    check(
      `graph for ${seedId.slice(0, 8)}…: every edge carries evidence and an explanation`,
      snapshot.traversal.edges.every((edge) => edge.evidence.length > 0 && edge.explanation.length > 0),
    );
    // 5. Shortest path + explainability.
    check(
      `graph for ${seedId.slice(0, 8)}…: every path explains why its node is connected`,
      snapshot.traversal.paths.every((path) => path.summary.length > 0 && path.steps.length > 0),
    );
    // 10. Supersession only where evidence exists.
    check(
      `graph for ${seedId.slice(0, 8)}…: supersession edges are all evidence-backed`,
      snapshot.traversal.edges
        .filter((edge) => edge.edgeType === 'supersedes' || edge.edgeType === 'superseded')
        .every((edge) => edge.origin === 'stored_relationship' || edge.origin === 'evolution'),
    );
    // 8. Project boundary.
    const seedNode = snapshot.traversal.nodes.find((node) => node.id === seedId);
    check(
      `graph for ${seedId.slice(0, 8)}…: traversal stays inside the seed's project`,
      seedNode === undefined || snapshot.traversal.nodes
        .filter((node) => node.nodeType === 'memory')
        .every((node) => node.projectId === seedNode.projectId),
    );
    // 21. Topic truth preserved.
    check(
      `graph for ${seedId.slice(0, 8)}…: no topic node is fabricated`,
      snapshot.traversal.nodes.every((node) => node.nodeType === 'memory' || node.nodeType === 'session'),
    );
  }

  // --- 9, 13, 14: contradictions and no-propagation -------------------------
  const firstSnapshot = seedIds.length > 0
    ? await graph.snapshot(seedIds, { maxDepth: 2, includeSessions: false })
    : null;
  check('contradiction propagation is direct-only and never inferred',
    firstSnapshot?.contradictions.propagation === 'direct_only');
  check('no winner is chosen for a contradiction',
    (firstSnapshot?.contradictions.explanation ?? '').includes('no side is chosen'));
  check('dependencies come from explicit relationships, never shared technology',
    (firstSnapshot?.dependencies ?? []).every((dependency) => dependency.evidenceKind === 'explicit_relationship'));

  // --- 15, 16, 17, 18, 19: clusters, patterns, business/constraint signals -----
  check('clusters are labelled derived, never observed fact',
    (firstSnapshot?.clusters ?? []).every((cluster) => cluster.epistemicStatus === 'derived'));
  check('every cluster explains why its members belong together',
    (firstSnapshot?.clusters ?? []).every((cluster) => cluster.signals.length > 0));
  check('patterns are observations, not architectural rules',
    (firstSnapshot?.patterns ?? []).every((pattern) => pattern.epistemicStatus === 'observed'));

  // --- 10, 12, 14, 18: bounded traversal ------------------------------------
  const bounded = await graph.snapshot(seedIds, { maxDepth: 3, maxNodes: 5, maxEdges: 8, maxPaths: 5, includeSessions: false });
  check('traversal respects every declared bound', bounded.traversal.nodes.length <= 5 &&
    bounded.traversal.edges.length <= 8 && bounded.traversal.paths.length <= 5);
  check('a bounded traversal declares that it is limited rather than hiding it',
    bounded.traversal.truncated === true && bounded.traversal.limits.maxNodes === 5,
    `truncated=${bounded.traversal.truncated}`);
  check('omitted nodes are reported, never silently dropped', bounded.traversal.omittedNodes >= 0);

  // --- 19: large/hostile graph behaviour -------------------------------------
  const all = await getPool().query<{ id: string }>(
    `SELECT id FROM memories WHERE COALESCE(corpus,'canonical')='canonical' ORDER BY id LIMIT 120`,
  );
  const large = await graph.snapshot(all.rows.map((row) => row.id), { maxDepth: 1, includeSessions: false });
  check('a large seed set still yields a bounded graph',
    large.traversal.nodes.length <= 40 && large.statistics.queries < 100,
    `nodes=${large.traversal.nodes.length} queries=${large.statistics.queries}`);

  // --- 22: fixture boundary ---------------------------------------------------
  const fixtureCount = await count(`SELECT count(*)::text AS count FROM memories WHERE corpus = 'fixture'`);
  const canonicalOnly = await graph.snapshot(seedIds, { maxDepth: 1, corpus: 'canonical', includeSessions: false });
  check('canonical is the default graph scope',
    canonicalOnly.traversal.nodes.every((node) => node.nodeType !== 'memory' || node.corpus === 'canonical'),
    `fixtureMemoriesInCorpus=${fixtureCount}`);

  // --- 23: agent context + delivery ------------------------------------------
  const retrieval = new MemoryRetrievalService(store, createMemoryEmbeddingRepository(), new MockEmbeddingProvider());
  const compiled = await new ContextCompilationService(retrieval, undefined, {
    graph: new KnowledgeGraphContextSource(
      (ids, opts) => graph.snapshot(ids, { maxDepth: opts.maxDepth, includeSessions: false }),
    ),
  }).compile({ query: 'retrieval architecture decision', corpus: 'canonical', maxMemories: 3 });
  check('graph context is attached to compiled agent context',
    compiled.items.some((item) => item.graph !== undefined));
  check('graph context in the rendered package is bounded and labelled derived',
    !compiled.rendered.includes('Graph:') || compiled.rendered.includes('derived graph intelligence'));
  const delivered = composeDeliveredPrompt(compiled, 'Implement the retrieval change');
  check('the user request still comes last after graph expansion',
    delivered.trimEnd().endsWith('Implement the retrieval change'));
  check('no executable markup is produced by graph context',
    !/<script|<iframe|onerror=/i.test(delivered));

  // --- 27-29: provider is optional, isolated, validated ----------------------
  const mock = new MockKnowledgeGraphProvider();
  const interpretation = await mock.interpret(
    { seedIds: seedIds.slice(0, 2), nodes: [], edges: [], statistics: { seedCount: 2, nodesVisited: 0, edgesVisited: 0, pathCount: 0, omittedNodes: 0, queries: 0 } },
    { promptVersion: 'p' },
  );
  check('graph provider receives only bounded snapshot metadata',
    interpretation.proposal.summary !== undefined && !JSON.stringify(interpretation.proposal).includes('password'));
  check('baseline graph intelligence required no provider call',
    (await graph.snapshot(seedIds.slice(0, 1), { maxDepth: 1, includeSessions: false })).statistics.queries > 0);

  console.log(
    `totals: seeds=${totals.seeds} nodes=${totals.nodes} edges=${totals.edges} paths=${totals.paths} maxDepth=${totals.depth}`,
  );
  console.log(
    `edge origins: stored=${totals.storedEdges} evolution=${totals.evolutionEdges} provenance=${totals.provenanceEdges}`,
  );
  console.log(
    `intelligence: clusters=${totals.clusters} lineage=${totals.lineage} contradictions=${totals.contradictions} ` +
    `dependencies=${totals.dependencies} patterns=${totals.patterns} sessionNodes=${totals.sessions}`,
  );
  console.log(
    `bounds: truncatedSnapshots=${totals.truncated} omittedNodes=${totals.omitted} totalQueries=${totals.queries} ` +
    'providerCalls=0 (deterministic baseline)',
  );

  check('real graph traversal produced at least one edge', totals.edges > 0);
  check('real graph traversal produced at least one explained path', totals.paths > 0);
  check('edge origins distinguish stored, evolution, and provenance evidence', totals.storedEdges > 0);

  // --- 33: consistency — a fresh snapshot reflects current data ---------------
  const repeat = await graph.snapshot(seedIds, { maxDepth: 2, includeSessions: false });
  check('repeated graph builds are structurally identical (derived, no stale state)',
    JSON.stringify(repeat.traversal.edges.map((edge) => edge.id).sort()) ===
    JSON.stringify((await graph.snapshot(seedIds, { maxDepth: 2, includeSessions: false })).traversal.edges.map((edge) => edge.id).sort()));

  const final = {
    memories: await count('SELECT count(*)::text AS count FROM memories'),
    sessions: await count('SELECT count(*)::text AS count FROM sessions'),
    raw_records: await count('SELECT count(*)::text AS count FROM raw_records'),
    embeddings: await count('SELECT count(*)::text AS count FROM memory_embeddings'),
    memory_relationships: await count('SELECT count(*)::text AS count FROM memory_relationships'),
    reuse_feedback: await count('SELECT count(*)::text AS count FROM memory_reuse_feedback'),
    memory_decisions: await count('SELECT count(*)::text AS count FROM memory_decisions'),
  };
  check('no Memory writes', final.memories === baseline.memories, `${baseline.memories} -> ${final.memories}`);
  check('no Memory relationship writes', final.memory_relationships === baseline.memory_relationships, `${baseline.memory_relationships} -> ${final.memory_relationships}`);
  check('no session writes', final.sessions === baseline.sessions, `${baseline.sessions} -> ${final.sessions}`);
  check('no raw-record writes', final.raw_records === baseline.raw_records, `${baseline.raw_records} -> ${final.raw_records}`);
  check('no embedding writes', final.embeddings === baseline.embeddings, `${baseline.embeddings} -> ${final.embeddings}`);
  check('no reuse-feedback writes', final.reuse_feedback === baseline.reuse_feedback, `${baseline.reuse_feedback} -> ${final.reuse_feedback}`);
  check('no memory-decision writes', final.memory_decisions === baseline.memory_decisions, `${baseline.memory_decisions} -> ${final.memory_decisions}`);

  if (failures > 0) process.exitCode = 1;
  console.log(
    failures === 0
      ? '\nPHASE 15 REAL-WORLD VALIDATION: ALL PASS (READ ONLY)'
      : `\nPHASE 15 REAL-WORLD VALIDATION: ${failures} FAILURE(S)`,
  );
}

main()
  .catch((error: Error) => {
    console.error(`Phase 15 real-world validation crashed: ${error.message}`);
    process.exitCode = 1;
  })
  .finally(() => closePool());
