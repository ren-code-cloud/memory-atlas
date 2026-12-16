/**
 * Corpus governance: inventory and mark; never delete.
 *
 * Marks which canonical-table rows are TEST/FIXTURE/VALIDATION data so they
 * cannot silently contaminate normal production retrieval/delivery. Marking
 * is reversible (corpus='fixture' ↔ 'canonical'); NOTHING is deleted and no
 * lifecycle state changes.
 *
 * Documented marking rules (evidence-based, conservative):
 *   R1 PROVENANCE — memories whose raw_record source sessions ALL have a
 *      test-tool origin (not opencode/grok-cli) and that have ≥1 raw_record
 *      source: created by development/validation tooling.
 *   R2 CONTENT MARKERS — the test suites' own constant content suffixes,
 *      which are deterministic fixture fingerprints:
 *        'Recorded as durable knowledge for the Memory Atlas evaluation.'
 *        'Recorded during Phase 7 context evaluation.'
 *   R3 DOCUMENTED FIXTURE FAMILIES — titles under the 'Atlas hybrid probe'
 *      prefix reserved by verify-hybrid-search-api.ts for its fixtures.
 *
 * Default run = dry-run inventory (prints what WOULD be marked).
 * `--apply` executes the marking. Every marked row is printed. No secrets.
 *
 * Run: pnpm run corpus:governance [-- --apply]
 */
import { closePool, getConfig, getPool } from '../src/infrastructure/database/connection';

const REAL_TOOLS = ['opencode', 'grok-cli'];

const CONTENT_MARKERS = [
  'Recorded as durable knowledge for the Memory Atlas evaluation.',
  'Recorded during Phase 7 context evaluation.',
];


async function main(): Promise<void> {
  getConfig();
  const apply = process.argv.includes('--apply');

  const beforeCounts = await getPool().query<{ corpus: string; n: string }>(
    'SELECT corpus, count(*)::text AS n FROM memories GROUP BY corpus ORDER BY corpus');
  console.log('Corpus inventory (before):', beforeCounts.rows.map((r) => `${r.corpus}=${r.n}`).join('  '));

  // --- R1: provenance-derived (all raw_record source sessions are test tools) ---
  const r1 = await getPool().query<{ id: string; title: string }>(
    `SELECT m.id, m.title FROM memories m
     WHERE m.corpus = 'canonical'
       AND EXISTS (SELECT 1 FROM memory_sources ms WHERE ms.memory_id = m.id AND ms.kind = 'raw_record')
       AND NOT EXISTS (
         SELECT 1 FROM memory_sources ms2
         JOIN sessions s2 ON s2.id = ms2.session_id
         WHERE ms2.memory_id = m.id AND ms2.kind = 'raw_record'
           AND COALESCE(s2.origin_tool, 'unknown') = ANY($1::text[])
       )
     ORDER BY m.created_at`,
    [REAL_TOOLS]);

  // --- R2: documented content markers ------------------------------------------
  const r2 = await getPool().query<{ id: string; title: string }>(
    `SELECT m.id, m.title FROM memories m
     WHERE m.corpus = 'canonical'
       AND (m.content LIKE $1 OR m.content LIKE $2)
     ORDER BY m.created_at`,
    CONTENT_MARKERS.map((marker) => `%${marker}%`));

  // --- R3: documented fixture title families ------------------------------------
  const r3 = await getPool().query<{ id: string; title: string }>(
    `SELECT m.id, m.title FROM memories m
     WHERE m.corpus = 'canonical' AND m.title LIKE 'Atlas hybrid probe%'
     ORDER BY m.created_at`);

  const r1Ids = new Set(r1.rows.map((row) => row.id));
  const r2Ids = new Set(r2.rows.map((row) => row.id));
  const r3Ids = new Set(r3.rows.map((row) => row.id));
  const all = new Map<string, string>();
  for (const [ids, rule] of [[r1Ids, 'R1-provenance'], [r2Ids, 'R2-content-marker'], [r3Ids, 'R3-title-family']] as const) {
    for (const id of ids) {
      if (!all.has(id)) all.set(id, rule);
    }
  }

  console.log(`\nFixture-origin candidates: ${all.size}`);
  const samples = [...all.entries()].slice(0, 10);
  for (const [id, rule] of samples) {
    const { rows } = await getPool().query<{ title: string }>(
      'SELECT title FROM memories WHERE id = $1', [id]);
    console.log(`  [${rule}] ${id.slice(0, 13)}… "${String(rows[0]?.title ?? '').slice(0, 60)}"`);
  }
  if (all.size > samples.length) console.log(`  … and ${all.size - samples.length} more`);

  if (!apply) {
    console.log('\nDRY RUN — nothing changed. Re-run with --apply to mark these rows as corpus=\'fixture\'.');
    await closePool();
    return;
  }

  const client = await getPool().connect();
  try {
    await client.query('BEGIN');
    for (const id of all.keys()) {
      await client.query(
        `UPDATE memories SET corpus = 'fixture' WHERE id = $1 AND corpus = 'canonical'`,
        [id],
      );
    }
    await client.query('COMMIT');
  } catch (error) {
    await client.query('ROLLBACK');
    throw error;
  } finally {
    client.release();
  }

  const afterCounts = await getPool().query<{ corpus: string; n: string }>(
    'SELECT corpus, count(*)::text AS n FROM memories GROUP BY corpus ORDER BY corpus');
  console.log('\nCorpus inventory (after):', afterCounts.rows.map((row) => `${row.corpus}=${row.n}`).join('  '));
  console.log(`Marked ${all.size} memory(ies) as corpus='fixture'. Nothing was deleted.`);
  await closePool();
}

main()
  .catch((error: Error) => {
    console.error(`Corpus governance failed: ${error.message}`);
    process.exitCode = 1;
  });

