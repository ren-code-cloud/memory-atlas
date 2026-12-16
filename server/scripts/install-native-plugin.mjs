/**
 * Installs the built Memory Atlas plugin into OpenCode's global plugin
 * directory so `opencode` picks it up in every project automatically.
 * Plain fs copy — no shell, no credentials, idempotent.
 */
import { copyFileSync, existsSync, mkdirSync, readFileSync, unlinkSync } from 'node:fs';
import { join } from 'node:path';
import { homedir } from 'node:os';

const source = join('server', 'src', 'native-plugin', 'dist', 'memory-atlas.js');
const targetDir = join(homedir(), '.config', 'opencode', 'plugins');
const target = join(targetDir, 'memory-atlas.js');
const legacyTarget = join(homedir(), '.config', 'opencode', 'plugin', 'memory-atlas.js');

if (!existsSync(source)) {
  console.error(`[memory-atlas] ${source} not found — run "pnpm run plugin:build" first.`);
  process.exit(1);
}
if (existsSync(legacyTarget) && !readFileSync(legacyTarget).equals(readFileSync(source))) {
  console.error(`[memory-atlas] legacy plugin differs from ${source}; resolve the duplicate before installing.`);
  process.exit(1);
}
mkdirSync(targetDir, { recursive: true });
copyFileSync(source, target);
if (existsSync(legacyTarget) && readFileSync(legacyTarget).equals(readFileSync(target))) {
  // Older installs used the singular directory, which current OpenCode also
  // recognizes for compatibility. Remove the identical duplicate so both
  // paths cannot register the same plugin twice.
  unlinkSync(legacyTarget);
}
console.log(`[memory-atlas] installed native plugin -> ${target}`);
