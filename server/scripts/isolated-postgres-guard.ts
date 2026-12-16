/**
 * Fail-closed guard for the disposable approval/persistence verification database.
 *
 * Safety rules enforced here (never bypass):
 * - Never touch the existing data-bearing database (`memory_atlas` on 5433).
 * - Never run migration 0014 against the existing database.
 * - Integration writes require an explicit isolated DATABASE_URL.
 * - The target must prove it is the isolated PostgreSQL 17 + pgvector instance.
 *
 * Required environment:
 *   MEMORY_ATLAS_ISOLATED_DATABASE_URL=
 *     postgres://memory_atlas_test:<pw>@localhost:5544/memory_atlas_isolated_test
 */
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { Pool } from 'pg';

export const ISOLATED_DB_NAME = 'memory_atlas_isolated_test';
export const ISOLATED_DB_USER = 'memory_atlas_test';
export const ISOLATED_DB_PORT = '5544';
export const FORBIDDEN_DB_NAME = 'memory_atlas';
export const FORBIDDEN_DB_PORT = '5433';

function loadDotEnvDatabaseUrl(): string | undefined {
  try {
    const raw = readFileSync(resolve(process.cwd(), '.env'), 'utf8');
    for (const line of raw.split(/\r?\n/)) {
      const trimmed = line.trim();
      if (!trimmed || trimmed.startsWith('#')) continue;
      const separator = trimmed.indexOf('=');
      if (separator === -1) continue;
      if (trimmed.slice(0, separator).trim() === 'DATABASE_URL') {
        return trimmed.slice(separator + 1).trim() || undefined;
      }
    }
  } catch {
    // No .env file; fall through to process.env only.
  }
  return undefined;
}

export function getIsolatedDatabaseUrl(): string {
  const isolated = process.env.MEMORY_ATLAS_ISOLATED_DATABASE_URL?.trim();
  if (!isolated) {
    throw new Error(
      'Refusing to run: MEMORY_ATLAS_ISOLATED_DATABASE_URL is not set. ' +
        'Set it to the disposable test database URL (port 5544, db memory_atlas_isolated_test). ' +
        'The existing DATABASE_URL is never used for integration writes.',
    );
  }
  let parsed: URL;
  try {
    parsed = new URL(isolated);
  } catch {
    throw new Error('Refusing to run: MEMORY_ATLAS_ISOLATED_DATABASE_URL is not a valid URL');
  }
  if (parsed.protocol !== 'postgres:' && parsed.protocol !== 'postgresql:') {
    throw new Error('Refusing to run: isolated URL must use the postgres/postgresql protocol');
  }
  const host = parsed.hostname.toLowerCase();
  if (host !== 'localhost' && host !== '127.0.0.1') {
    throw new Error(`Refusing to run: isolated host must be localhost/127.0.0.1 (got ${host})`);
  }
  const port = parsed.port || '';
  if (port !== ISOLATED_DB_PORT) {
    throw new Error(
      `Refusing to run: isolated port must be ${ISOLATED_DB_PORT} (got ${port || '(default)'}). ` +
        `Port ${FORBIDDEN_DB_PORT} is the data-bearing database and is forbidden.`,
    );
  }
  const dbName = decodeURIComponent(parsed.pathname.replace(/^\//, ''));
  if (dbName !== ISOLATED_DB_NAME) {
    throw new Error(
      `Refusing to run: isolated database name must be ${ISOLATED_DB_NAME} (got ${dbName || '(empty)'})`,
    );
  }
  const user = decodeURIComponent(parsed.username);
  if (user !== ISOLATED_DB_USER) {
    throw new Error(
      `Refusing to run: isolated user must be ${ISOLATED_DB_USER} (got ${user || '(empty)'})`,
    );
  }
  const dataBearing = process.env.DATABASE_URL?.trim() ?? loadDotEnvDatabaseUrl();
  if (dataBearing && dataBearing === isolated) {
    throw new Error(
      'Refusing to run: isolated URL must not equal the data-bearing DATABASE_URL',
    );
  }
  return isolated;
}

/** Connects to the isolated URL and proves database identity. Fails closed. */
export async function assertIsolatedDatabaseIdentity(
  isolatedUrl: string,
  options: { requireVector?: boolean } = {},
): Promise<void> {
  const requireVector = options.requireVector ?? true;
  const pool = new Pool({ connectionString: isolatedUrl, connectionTimeoutMillis: 5_000 });
  try {
    const identity = await pool.query(
      'SELECT current_database() AS db, version() AS version',
    );
    const db: string = identity.rows[0]?.db as string;
    const version = identity.rows[0]?.version as string;
    if (db as string !== (ISOLATED_DB_NAME as string)) {
      throw new Error(
        `Refusing to write: connected database is ${db}, expected ${ISOLATED_DB_NAME}`,
      );
    }
    if ((db as string) === (FORBIDDEN_DB_NAME as string)) {
      throw new Error('Refusing to write: connected to the data-bearing database');
    }
    if (!/PostgreSQL 17\./.test(version)) {
      throw new Error(`Refusing to run: expected PostgreSQL 17, got: ${version}`);
    }
    const vector = await pool.query(
      "SELECT 1 FROM pg_extension WHERE extname = 'vector'",
    );
    if (requireVector && vector.rowCount !== 1) {
      throw new Error('Refusing to run: pgvector extension is missing on the isolated database');
    }
    console.log(`[isolated-guard] identity ok db=${db} port=${ISOLATED_DB_PORT} pg=17 vector=${vector.rowCount === 1 ? 'present' : 'pending-migration'}`);
  } finally {
    await pool.end();
  }
}

/** Validates env + live identity, then points repository code at the isolated DB. */
export async function useIsolatedDatabase(): Promise<string> {
  const isolatedUrl = getIsolatedDatabaseUrl();
  await assertIsolatedDatabaseIdentity(isolatedUrl);
  // Repository singletons read DATABASE_URL via getConfig()/getPool() on first
  // use. Point this process at the isolated URL only after identity is proven.
  // Clear any cached config from a previous call in long-lived processes.
  process.env.DATABASE_URL = isolatedUrl;
  const connection = await import('../src/infrastructure/database/connection');
  await connection.closePool().catch(() => undefined);
  return isolatedUrl;
}
