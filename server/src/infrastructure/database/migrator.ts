/** Applies versioned SQL migrations in filename order with checksum tracking. */
import { readdirSync, readFileSync } from 'node:fs';
import { createHash } from 'node:crypto';
import { join, resolve } from 'node:path';
import type { PoolClient } from 'pg';
import { closePool, getPool } from './connection';

// Resolved from the repository root; all db:* scripts run there via npm.
const MIGRATIONS_DIR = resolve(process.cwd(), 'server/src/infrastructure/database/migrations');
const MIGRATION_PATTERN = /^\d{4}_[a-z0-9_]+\.sql$/;

interface AppliedMigration {
  name: string;
  checksum: string;
}

function listMigrationFiles(): string[] {
  return readdirSync(MIGRATIONS_DIR)
    .filter((name) => MIGRATION_PATTERN.test(name))
    .sort();
}

function checksumOf(sql: string): string {
  return createHash('sha256').update(sql).digest('hex').slice(0, 16);
}

async function ensureTrackingTable(client: PoolClient): Promise<void> {
  await client.query(`
    CREATE TABLE IF NOT EXISTS schema_migrations (
      name       text        PRIMARY KEY,
      checksum   text        NOT NULL,
      applied_at timestamptz NOT NULL DEFAULT now()
    )
  `);
}

export async function runMigrations(): Promise<{ applied: string[]; skipped: string[] }> {
  const pool = getPool();
  const client = await pool.connect();
  const applied: string[] = [];
  const skipped: string[] = [];

  try {
    await client.query('BEGIN');
    await ensureTrackingTable(client);
    const { rows } = await client.query<AppliedMigration>(
      'SELECT name, checksum FROM schema_migrations ORDER BY name',
    );
    const appliedByName = new Map(rows.map((row) => [row.name, row.checksum]));
    await client.query('COMMIT');

    for (const file of listMigrationFiles()) {
      const sql = readFileSync(join(MIGRATIONS_DIR, file), 'utf8');
      const checksum = checksumOf(sql);
      const existing = appliedByName.get(file);

      if (existing) {
        if (existing !== checksum) {
          throw new Error(
            `Migration ${file} was already applied but its checksum changed. ` +
              'Applied migrations are immutable; create a new migration instead.',
          );
        }
        skipped.push(file);
        continue;
      }

      const tx = await pool.connect();
      try {
        await tx.query('BEGIN');
        await tx.query(sql);
        await tx.query('INSERT INTO schema_migrations (name, checksum) VALUES ($1, $2)', [
          file,
          checksum,
        ]);
        await tx.query('COMMIT');
        applied.push(file);
        console.log(`applied  ${file}`);
      } catch (error) {
        await tx.query('ROLLBACK');
        throw new Error(`Migration ${file} failed: ${(error as Error).message}`);
      } finally {
        tx.release();
      }
    }

    for (const file of skipped) console.log(`skipped  ${file}`);
    return { applied, skipped };
  } finally {
    client.release();
    await closePool();
  }
}

const invokedDirectly = process.argv[1]?.replace(/\\/g, '/').endsWith('migrator.ts');

if (invokedDirectly) {
  runMigrations()
    .then(({ applied }) => {
      console.log(applied.length > 0 ? 'Migrations complete.' : 'Database already up to date.');
    })
    .catch((error: Error) => {
      console.error(error.message);
      process.exitCode = 1;
    });
}
