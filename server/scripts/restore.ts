/**
 * Restore the Memory Atlas database from a pg_dump custom-format file.
 * Usage: pnpm run db:restore -- backups/memory_atlas_<stamp>.dump
 *
 * DESTRUCTIVE: drops and recreates the database before restoring.
 * The Docker volume itself is untouched; only the logical database is replaced.
 */
import { execSync } from 'node:child_process';
import { existsSync, readFileSync } from 'node:fs';
import { resolve } from 'node:path';

function env(key: string): string {
  try {
    for (const line of readFileSync(resolve('.env'), 'utf8').split(/\r?\n/)) {
      const match = /^([A-Z_]+)=(.*)$/.exec(line.trim());
      if (match && match[1] === key) return match[2];
    }
  } catch {
    // fall through to process.env
  }
  return process.env[key] ?? '';
}

const dumpFile = resolve(process.argv[2] ?? '');
if (!dumpFile || !existsSync(dumpFile)) {
  console.error('Usage: pnpm run db:restore -- backups/<file>.dump');
  process.exit(1);
}

const container = 'memory-atlas-db';
const user = env('POSTGRES_USER') || 'memory_atlas';
const database = env('POSTGRES_DB') || 'memory_atlas';

console.log(`Restoring ${dumpFile} into database "${database}"...`);
execSync(
  `docker exec ${container} psql -U ${user} -d postgres ` +
    `-c "DROP DATABASE IF EXISTS ${database}" -c "CREATE DATABASE ${database}"`,
  { stdio: 'inherit' },
);
execSync(`docker exec -i ${container} pg_restore -U ${user} -d ${database} --no-owner < "${dumpFile}"`, {
  stdio: 'inherit',
});
console.log('Restore complete.');
