/**
 * Applies migrations 0001-0014 to the ISOLATED disposable database only and
 * verifies the durable-proposal schema. Never touches the data-bearing DB.
 *
 * Usage (PowerShell):
 *   $env:ISOLATED_POSTGRES_PASSWORD="..."
 *   docker compose -f docker-compose.isolated-test.yml up -d
 *   $env:MEMORY_ATLAS_ISOLATED_DATABASE_URL="postgres://memory_atlas_test:...@localhost:5544/memory_atlas_isolated_test"
 *   pnpm exec tsx server/scripts/verify-isolated-migrations.ts
 */
import { readdirSync, readFileSync } from 'node:fs';
import { createHash } from 'node:crypto';
import { join, resolve } from 'node:path';
import { Pool } from 'pg';
import { getIsolatedDatabaseUrl, assertIsolatedDatabaseIdentity } from './isolated-postgres-guard';

const MIGRATIONS_DIR = resolve(process.cwd(), 'server/src/infrastructure/database/migrations');
const MIGRATION_PATTERN = /^\d{4}_[a-z0-9_]+\.sql$/;

const REQUIRED_COLUMNS = [
  'proposal_json',
  'proposal_context',
  'proposal_version',
  'presented_at',
  'decided_at',
];

const REQUIRED_INDEXES = [
  'idx_memory_decisions_one_pending_external',
  'idx_memory_decisions_pending_external_session',
  'idx_memory_decisions_external_ref',
];

const failures: string[] = [];
let passed = 0;

function check(label: string, ok: boolean, detail?: string): void {
  console.log(`[${ok ? 'PASS' : 'FAIL'}] ${label}${!ok && detail ? ` — ${detail}` : ''}`);
  if (ok) passed += 1;
  else failures.push(label);
}

function checksumOf(sql: string): string {
  return createHash('sha256').update(sql).digest('hex').slice(0, 16);
}

async function main(): Promise<void> {
  const isolatedUrl = getIsolatedDatabaseUrl();
  await assertIsolatedDatabaseIdentity(isolatedUrl, { requireVector: false });
  const pool = new Pool({ connectionString: isolatedUrl, connectionTimeoutMillis: 5_000 });
  try {
    await pool.query(`CREATE TABLE IF NOT EXISTS schema_migrations (
      name text PRIMARY KEY, checksum text NOT NULL, applied_at timestamptz NOT NULL DEFAULT now())`);
    const applied = new Map<string, string>(
      (await pool.query('SELECT name, checksum FROM schema_migrations ORDER BY name')).rows
        .map((row) => [row.name as string, row.checksum as string]),
    );
    const files = readdirSync(MIGRATIONS_DIR).filter((n) => MIGRATION_PATTERN.test(n)).sort();
    check('migration files include 0001 through 0014 in order',
      files.length === 14 && files[0] === '0001_extensions.sql' &&
      files[files.length - 1] === '0014_durable_external_proposals.sql',
      `actual=${files.join(',')}`);
    for (const file of files) {
      const sql = readFileSync(join(MIGRATIONS_DIR, file), 'utf8');
      const checksum = checksumOf(sql);
      const existing = applied.get(file);
      if (existing) {
        check(`migration checksum stable: ${file}`, existing === checksum);
        if (existing !== checksum) {
          throw new Error(`Migration ${file} changed after being applied; refusing to proceed`);
        }
        continue;
      }
      const client = await pool.connect();
      try {
        await client.query('BEGIN');
        await client.query(sql);
        await client.query('INSERT INTO schema_migrations (name, checksum) VALUES ($1, $2)', [file, checksum]);
        await client.query('COMMIT');
        console.log(`applied  ${file}`);
      } catch (error) {
        await client.query('ROLLBACK');
        throw new Error(`Migration ${file} failed: ${(error as Error).message}`);
      } finally {
        client.release();
      }
    }

    const names = (await pool.query('SELECT name FROM schema_migrations ORDER BY name')).rows
      .map((row) => row.name as string);
    check('schema_migrations includes 0014_durable_external_proposals.sql',
      names.includes('0014_durable_external_proposals.sql'), `actual=${names.join(',')}`);
    check('all 14 migrations applied', names.length === 14, `actual=${names.length}`);

    const columns = new Set((await pool.query(
      `SELECT column_name FROM information_schema.columns WHERE table_name = 'memory_decisions'`,
    )).rows.map((row) => row.column_name as string));
    for (const column of REQUIRED_COLUMNS) {
      check(`memory_decisions has column ${column}`, columns.has(column));
    }
    check('memory_decisions keeps pre-0014 external_ref column', columns.has('external_ref'));

    const indexes = new Set((await pool.query(
      `SELECT indexname FROM pg_indexes WHERE tablename = 'memory_decisions'`,
    )).rows.map((row) => row.indexname as string));
    for (const index of REQUIRED_INDEXES) {
      check(`memory_decisions has index ${index}`, indexes.has(index));
    }

    const constraint = await pool.query(
      `SELECT conname FROM pg_constraint WHERE conrelid = 'memory_decisions'::regclass AND conname = 'memory_decisions_pending_proposal_check'`,
    );
    check('pending-proposal CHECK constraint exists', (constraint.rowCount ?? 0) === 1);

    const decisionCheck = await pool.query(
      `SELECT pg_get_constraintdef(oid) AS def FROM pg_constraint WHERE conrelid = 'memory_decisions'::regclass AND conname = 'memory_decisions_decision_check'`,
    );
    const def = (decisionCheck.rows[0]?.def as string) ?? '';
    check("decision CHECK allows 'pending'", def.includes("'pending'"), `actual=${def}`);

    const versionRow = await pool.query('SELECT version() AS version');
    check('isolated database is PostgreSQL 17',
      /PostgreSQL 17\./.test(versionRow.rows[0].version as string));
    const vectorRow = await pool.query("SELECT 1 FROM pg_extension WHERE extname = 'vector'");
    check('pgvector extension present', (vectorRow.rowCount ?? 0) === 1);
    const dbRow = await pool.query('SELECT current_database() AS db');
    check('connected database is the isolated test database',
      (dbRow.rows[0].db as string) === 'memory_atlas_isolated_test',
      `actual=${dbRow.rows[0].db as string}`);
  } finally {
    await pool.end();
  }

  console.log(`\nisolated migration verification: ${passed} passed, ${failures.length} failed`);
  if (failures.length > 0) {
    console.log(`failures:\n- ${failures.join('\n- ')}`);
    process.exit(1);
  }
}

main().catch((error: Error) => {
  console.error(`[FAIL] isolated migration verification: ${error.message}`);
  process.exit(1);
});
