/**
 * Logical backup of the Memory Atlas database.
 * Usage: pnpm run db:backup [outputDirectory]
 * Produces a compressed custom-format dump in backups/.
 */
import { execSync } from 'node:child_process';
import { mkdirSync, readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';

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

const container = 'memory-atlas-db';
const user = env('POSTGRES_USER') || 'memory_atlas';
const database = env('POSTGRES_DB') || 'memory_atlas';

const outDir = resolve(process.argv[2] ?? 'backups');
mkdirSync(outDir, { recursive: true });

const stamp = new Date().toISOString().replace(/[:.]/g, '-');
const file = join(outDir, `memory_atlas_${stamp}.dump`);

execSync(`docker exec ${container} pg_dump -U ${user} -Fc ${database} > "${file}"`, {
  stdio: 'inherit',
});
console.log(`Backup written: ${file}`);
