/**
 * Post-restart persistence probe.
 * Asserts the data seeded by verify-persistence.ts survived container
 * recreation. Run: pnpm run db:check
 */
import { closePool, getPool } from '../src/infrastructure/database/connection';

async function main(): Promise<void> {
  const pool = getPool();
  const counts = await pool.query<{ table_name: string; rows: string }>(`
    SELECT 'projects' AS table_name, count(*)::text AS rows FROM projects
    UNION ALL SELECT 'features', count(*)::text FROM features
    UNION ALL SELECT 'sessions', count(*)::text FROM sessions
    UNION ALL SELECT 'raw_records', count(*)::text FROM raw_records
    UNION ALL SELECT 'memories', count(*)::text FROM memories
    UNION ALL SELECT 'memory_sources', count(*)::text FROM memory_sources
    UNION ALL SELECT 'memory_relationships', count(*)::text FROM memory_relationships
    UNION ALL SELECT 'tags', count(*)::text FROM tags
  `);
  console.log('Row counts after container recreation:');
  for (const row of counts.rows) console.log(`  ${row.table_name}: ${row.rows}`);

  const superseded = await pool.query<{ count: string }>(
    "SELECT count(*)::text AS count FROM memories WHERE status = 'superseded'",
  );
  const ok = Number(superseded.rows[0].count) >= 1 && counts.rows.every((row) => Number(row.rows) >= 1);
  console.log(ok ? '\nPERSISTENCE ACROSS RECREATION: PASS' : '\nPERSISTENCE ACROSS RECREATION: FAIL');
  if (!ok) process.exitCode = 1;
}

main()
  .catch((error: Error) => {
    console.error(error.message);
    process.exitCode = 1;
  })
  .finally(() => closePool());
