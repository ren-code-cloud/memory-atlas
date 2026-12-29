import { createHash } from 'node:crypto';
import { existsSync, readdirSync, readFileSync, statSync, writeFileSync } from 'node:fs';
import { join, relative, resolve } from 'node:path';

const backup =
  'C:\\Users\\Async Dev\\Desktop\\Personal Projects\\memory-atlas-backups\\MA-UX-01-preimplementation-20261228-111547';
const root = resolve(process.cwd());
const manifest = readFileSync(join(backup, 'manifest.tsv'), 'utf8')
  .trim()
  .split(/\r?\n/)
  .slice(1);

let missing = 0;
let mismatched = 0;
let ok = 0;
const missingPaths = [];
const mismatchedPaths = [];

for (const line of manifest) {
  const [rel, bytes, sha] = line.split('\t');
  const dest = join(backup, 'files', rel);
  if (!existsSync(dest)) {
    missing += 1;
    missingPaths.push(rel);
    continue;
  }
  const buf = readFileSync(dest);
  const hash = createHash('sha256').update(buf).digest('hex');
  if (buf.length !== Number(bytes) || hash !== sha) {
    mismatched += 1;
    mismatchedPaths.push(rel);
  } else {
    ok += 1;
  }
}

const exclude = new Set([
  '.git', 'node_modules', 'target', 'dist', '.pnpm-store', '.venv', '.playwright-mcp',
  '.mypy_cache', '.pytest_cache', '.ruff_cache', '__pycache__', '.env',
]);

function walk(dir, out) {
  for (const ent of readdirSync(dir, { withFileTypes: true })) {
    if (exclude.has(ent.name)) continue;
    const full = join(dir, ent.name);
    if (ent.isDirectory()) walk(full, out);
    else if (ent.isFile()) out.push(relative(root, full).split('\\').join('/'));
  }
}

const current = [];
walk(root, current);
const manifestSet = new Set(manifest.map((line) => line.split('\t')[0]));
const currentSet = new Set(current);
const added = current.filter((rel) => !manifestSet.has(rel)).sort();
const removed = [...manifestSet].filter((rel) => !currentSet.has(rel)).sort();
const modified = [];
for (const line of manifest) {
  const [rel, bytes, sha] = line.split('\t');
  const src = join(root, rel);
  if (!existsSync(src) || !statSync(src).isFile()) continue;
  const buf = readFileSync(src);
  const hash = createHash('sha256').update(buf).digest('hex');
  if (buf.length !== Number(bytes) || hash !== sha) modified.push(rel);
}
modified.sort();

const out = {
  backupFilesChecked: manifest.length,
  backupOk: ok,
  backupMissing: missing,
  backupMismatched: mismatched,
  missingPaths,
  mismatchedPaths,
  workspaceAdded: added.length,
  workspaceRemoved: removed.length,
  workspaceModified: modified.length,
  added,
  removed,
  modified,
};
writeFileSync(
  join(root, 'docs', 'implementation', 'ma-ux-01-backup-recheck.json'),
  JSON.stringify(out, null, 2),
);
console.log(
  JSON.stringify(
    {
      backupFilesChecked: out.backupFilesChecked,
      backupOk: ok,
      backupMissing: missing,
      backupMismatched: mismatched,
      workspaceAdded: added.length,
      workspaceRemoved: removed.length,
      workspaceModified: modified.length,
      modified,
      added,
      removed,
    },
    null,
    2,
  ),
);
