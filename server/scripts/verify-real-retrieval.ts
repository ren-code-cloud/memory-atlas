/**
 * Real-provider retrieval regression coverage (live API + isolated DB).
 * Companion to the mock-pinned `verify-hybrid-search-api.ts`: that suite
 * pins mock-provider behavior; THIS suite pins real-embedding behavior.
 * Neither suite may weaken the other's assertions.
 *
 * Prerequisites: API at API_BASE using openai-compatible/nomic-embed-text,
 * Ollama reachable, DATABASE_URL pointing at the isolated database for the
 * repository-level probes. Creates nothing; deletes nothing.
 * Run: API_BASE=http://127.0.0.1:4310 DATABASE_URL=... pnpm exec tsx server/scripts/verify-real-retrieval.ts
 */
import { Pool } from 'pg';
import { createPostgresStore, createMemoryEmbeddingRepository } from '../src/infrastructure/database/repositories/index.js';
import { MemoryRetrievalService } from '../src/application/services/memoryRetrievalService.js';
import { MemoryHybridSearchService } from '../src/application/services/memoryHybridSearchService.js';
import { OpenAiCompatibleEmbeddingProvider } from '../src/infrastructure/llm/openAiCompatibleEmbeddingProvider.js';

const API = process.env.API_BASE ?? 'http://127.0.0.1:4310';
const failures: string[] = [];
let passed = 0;
function check(label: string, ok: boolean, detail = ''): void {
  console.log(`[${ok ? 'PASS' : 'FAIL'}] ${label}${ok ? '' : ` — ${detail}`}`);
  if (ok) passed += 1; else failures.push(label);
}
async function api(path: string, body?: unknown): Promise<{ status: number; json: any }> {
  const res = await fetch(`${API}${path}`, {
    method: 'POST', headers: { 'content-type': 'application/json' },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  return { status: res.status, json: await res.json().catch(() => null) };
}

async function main(): Promise<void> {
  // --- live API: real provider identity + effective threshold ----------------
  const probe = await api('/api/memories/search', { query: 'retrieval probe', limit: 1 });
  check('search: HTTP 200', probe.status === 200, `status=${probe.status}`);
  check('search: real provider identity',
    probe.json?.meta?.provider === 'openai-compatible' && probe.json?.meta?.model === 'nomic-embed-text',
    JSON.stringify(probe.json?.meta));
  const floor = probe.json?.meta?.minSimilarityFloor;
  check('search: floor in evidence-based band [0.5, 0.7]',
    typeof floor === 'number' && floor >= 0.5 && floor <= 0.7, `floor=${floor}`);

  // --- relevant query: exact title resolves first ---------------------------
  const exact = await api('/api/memories/search', { query: 'Terminal bell disabled', limit: 5 });
  check('search: exact title ranks first',
    exact.json?.results?.[0]?.memory?.title === 'Terminal bell disabled' &&
    exact.json?.results?.[0]?.matchType === 'exact',
    JSON.stringify(exact.json?.results?.[0]?.memory?.title));

  // --- unrelated query: empty, not an error ----------------------------------
  const noise = await api('/api/memories/search', { query: 'sourdough bread baking starter hydration', limit: 5 });
  check('search: unrelated query returns zero results (no noise)',
    noise.status === 200 && noise.json?.results?.length === 0,
    `status=${noise.status} count=${noise.json?.results?.length}`);

  // --- determinism ------------------------------------------------------------
  const a = await api('/api/memories/search', { query: 'PNG image encoding performance', limit: 5 });
  const b = await api('/api/memories/search', { query: 'PNG image encoding performance', limit: 5 });
  check('search: repeated query is deterministic',
    JSON.stringify(a.json?.results) === JSON.stringify(b.json?.results));
  const pngTitles = (a.json?.results ?? []).map((r: any) => r.memory.title);
  check('search: PNG query surfaces the PNG memory',
    pngTitles.includes('Move PNG encoding to a worker pool'), pngTitles.join(' | '));

  // --- corpus isolation --------------------------------------------------------
  const canon = await api('/api/memories/search', { query: 'quantum flux calibration', limit: 8 });
  const all = await api('/api/memories/search', { query: 'quantum flux calibration', limit: 8, corpus: 'all' });
  const canonTitles = (canon.json?.results ?? []).map((r: any) => r.memory.title);
  const allTitles = (all.json?.results ?? []).map((r: any) => r.memory.title);
  check('search: default corpus hides fixture rows',
    !canonTitles.some((t: string) => t.includes('quantum flux')), canonTitles.join(' | '));
  check('search: explicit corpus=all reveals fixture rows',
    allTitles.some((t: string) => t.includes('quantum flux')), allTitles.join(' | '));
  const badCorpus = await api('/api/memories/search', { query: 'x', corpus: 'bogus' });
  check('search: invalid corpus -> 400', badCorpus.status === 400, `status=${badCorpus.status}`);
  const blank = await api('/api/memories/search', { query: '   ' });
  check('search: blank query -> 400', blank.status === 400, `status=${blank.status}`);

  // --- repository level: stored vectors need no Ollama ------------------------
  const pool = new Pool({ connectionString: process.env.DATABASE_URL });
  try {
    const repo = createMemoryEmbeddingRepository();
    const selfId = '01a1b69d-e7ac-7b5c-822d-b1050866680d';
    const stored = await repo.findByIdentity(selfId, 'openai-compatible', 'nomic-embed-text');
    check('repo: stored real vector readable', stored !== null && stored.vector.length === 768);
    if (stored) {
      const hits = await repo.searchSimilar(stored.vector,
        { statuses: ['active'], corpus: 'all' }, 5,
        { provider: 'openai-compatible', model: 'nomic-embed-text' });
      // Duplicate-composite twins share byte-identical vectors: every
      // similarity-1.0 hit is an exact vector match, including self.
      const exact = hits.filter((h) => h.similarity === 1);
      check('repo: exact vector match without Ollama',
        exact.length > 0 && exact.some((h) => h.memoryId === selfId),
        JSON.stringify(hits.slice(0, 2).map((h) => [h.memoryId.slice(0, 8), h.similarity])));
    }
  } finally {
    await pool.end();
  }

  // --- dead provider: explicit failure, no fabrication --------------------------
  const store = createPostgresStore();
  const dead = new OpenAiCompatibleEmbeddingProvider({
    baseUrl: 'http://127.0.0.1:5599/v1', model: 'nomic-embed-text', dimensions: 768, timeoutMs: 3000,
  });
  const deadRetrieval = new MemoryRetrievalService(store, createMemoryEmbeddingRepository(), dead);
  let threw = '';
  try { await deadRetrieval.search({ query: 'anything' }); }
  catch (error) { threw = (error as Error).constructor.name; }
  check('retrieval: dead provider throws (no fake hits)', threw.includes('EmbeddingProviderError'), threw || 'no throw');
  const deadHybrid = new MemoryHybridSearchService(store, deadRetrieval, { minSimilarity: 0.55 });
  let hthrew = '';
  try { await deadHybrid.search({ query: 'anything', limit: 5 }); }
  catch (error) { hthrew = (error as Error).constructor.name; }
  check('hybrid: dead provider surfaces (no silent fallback)', hthrew.includes('EmbeddingProviderError'), hthrew || 'no throw');

  // --- dead database: explicit connection failure --------------------------------
  const badPool = new Pool({ connectionString: 'postgres://memory_atlas_test:wrong@localhost:5599/no_db', connectionTimeoutMillis: 2000 });
  let dbErr = '';
  try { await badPool.query('SELECT 1'); } catch (error) { dbErr = (error as Error).constructor.name; } finally { await badPool.end(); }
  check('database: unreachable target fails explicitly', dbErr.length > 0, 'silent success');

  const { closePool } = await import('../src/infrastructure/database/connection.js');
  await closePool().catch(() => undefined);
  console.log(`\nreal retrieval verification: ${passed} passed, ${failures.length} failed`);
  if (failures.length > 0) { console.log(`failures:\n- ${failures.join('\n- ')}`); process.exit(1); }
}

main().catch((error: Error) => { console.error(`[FAIL] real retrieval verification: ${error.message}`); process.exit(1); });
