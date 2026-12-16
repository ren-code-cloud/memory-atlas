/**
 * Windows-safe agent executable resolution at the launch boundary.
 *
 * Bare npm shim names are resolved to their packaged executable because Node
 * cannot spawn .cmd/.bat shims without a shell, and .ps1 files directly.
 * Argument-array execution avoids shell interpolation; unresolvable commands
 * fail with actionable guidance.
 */
import { existsSync, readFileSync } from 'node:fs';
import { delimiter, join } from 'node:path';
import { spawnSync } from 'node:child_process';

export interface ResolvedCommand {
  command: string;
  prefix: string[];
}

export class CommandResolutionError extends Error {}

function isExe(path: string): boolean {
  return /\.exe$/i.test(path);
}

function isScriptShim(path: string): boolean {
  return /\.(cmd|bat|ps1)$/i.test(path);
}

/**
 * Extracts the executable an npm shim wraps. Handles both shim flavors:
 *   .cmd : "%dp0%\node_modules\<pkg>\bin\<tool>.exe"
 *   .ps1 : "$basedir/node_modules/<pkg>/bin/<tool>.exe"
 */
function shimTarget(shimPath: string): string | null {
  let text = '';
  try {
    text = readFileSync(shimPath, 'utf8');
  } catch {
    return null;
  }
  const dir = join(shimPath, '..');
  const cmdMatch = text.match(/%(?:dp0|%~dp0)%?\\?((?:[\w.\- ]+\\)+[\w.\- ]+\.exe)/i);
  if (cmdMatch) {
    const target = join(dir, cmdMatch[1].replace(/^\\/, ''));
    if (existsSync(target)) return target;
  }
  const ps1Match = text.match(/\$basedir(?:\/|\\)((?:[\w.\- ]+\/)+[\w.\- ]+\.exe)/i);
  if (ps1Match) {
    const target = join(dir, ps1Match[1].replace(/^[\\/]/, ''));
    if (existsSync(target)) return target;
  }
  return null;
}

/** Legacy fallback: standard-layout binary named after the shim itself. */
function packageBinaryBesideShim(shimPath: string): string | null {
  const dir = join(shimPath, '..');
  const base = shimPath.replace(/^.*[/\\]/, '').replace(/\.(cmd|bat|ps1)$/i, '');
  if (!base) return null;
  const candidate = join(dir, 'node_modules', base, 'bin', `${base}.exe`);
  return existsSync(candidate) ? candidate : null;
}

function whereResults(name: string): string[] {
  try {
    const result = spawnSync('where.exe', [name], { encoding: 'utf8' });
    if (result.status !== 0 || typeof result.stdout !== 'string') return [];
    return result.stdout.split(/\r?\n/).map((line) => line.trim()).filter((line) => line.length > 0);
  } catch {
    return [];
  }
}

/** Shim -> real executable, or null. Never returns the shim itself. */
function upgradableShim(shimPath: string): string | null {
  return shimTarget(shimPath) ?? packageBinaryBesideShim(shimPath);
}

/**
 * Resolves the configured *_COMMAND value into a spawnable argv[0].
 * Accepts "exe", quoted exe + prefix args ("C:\x\a.exe" --flag), absolute or
 * PATH-relative paths (with or without extension), bare names searched on
 * PATH, and npm script shims (upgraded to their embedded executable).
 */
export function resolveAgentCommand(
  raw: string,
  opts: { pathEnv?: string } = {},
): ResolvedCommand {
  const parts = [...raw.trim().matchAll(/"([^"]*)"|(\S+)/g)].map((m) => m[1] ?? m[2] ?? '');
  const requested = parts[0] ?? '';
  const prefix = parts.slice(1);
  if (!requested) {
    throw new CommandResolutionError('No agent command configured.');
  }

  // Absolute/relative path WITH .exe extension: use as-is when it exists.
  if (isExe(requested)) {
    if (existsSync(requested)) return { command: requested, prefix };
    throw new CommandResolutionError(
      `Configured agent executable does not exist: "${requested}". Fix OPENCODE_COMMAND.`,
    );
  }

  // Explicit script shim: never spawned directly (Node .cmd/.bat -> EINVAL;
  // .ps1 is not a spawnable target). Resolve to its embedded executable.
  if (isScriptShim(requested)) {
    if (existsSync(requested)) {
      const upgraded = upgradableShim(requested);
      if (upgraded) return { command: upgraded, prefix };
    }
    throw new CommandResolutionError(
      `"${requested}" is a ${requested.split('.').pop()} shim. Node cannot spawn .cmd/.bat/.ps1 ` +
        `directly (spawn EINVAL), and shells are deliberately not used because the prompt must ` +
        `stay data, and no wrapped executable could be located. Point OPENCODE_COMMAND at the ` +
        `real executable, e.g. "%APPDATA%\\npm\\node_modules\\opencode-ai\\bin\\opencode.exe".`,
    );
  }

  // Path WITHOUT extension but containing a directory separator: try <path>.exe.
  if (/[\\/]/.test(requested)) {
    const withExe = `${requested}.exe`;
    if (existsSync(withExe)) return { command: withExe, prefix };
    throw new CommandResolutionError(
      `Configured agent path not found (tried "${withExe}"). Fix OPENCODE_COMMAND.`,
    );
  }

  // Bare name: search PATH for a spawnable .exe; shims inform but never win.
  const searchPath = opts.pathEnv ?? process.env.PATH ?? '';
  const hits = whereResults(requested);
  const exeHits = hits.filter(isExe);
  if (exeHits.length > 0 && existsSync(exeHits[0])) {
    return { command: exeHits[0], prefix };
  }
  for (const hit of hits.filter(isScriptShim)) {
    const upgraded = upgradableShim(hit);
    if (upgraded) return { command: upgraded, prefix };
  }

  // Last resort: a bare-name .exe sitting in one of the PATH dirs that
  // where.exe may have missed (e.g., PATHEXT quirks).
  for (const dir of searchPath.split(delimiter)) {
    if (!dir) continue;
    const candidate = join(dir, `${requested}.exe`);
    if (existsSync(candidate)) return { command: candidate, prefix };
  }

  const found = hits.length > 0 ? ` Found only: ${hits.join(', ')}.` : '';
  throw new CommandResolutionError(
    `Could not resolve a spawnable executable for "${requested}".${found} ` +
      `Set OPENCODE_COMMAND to the real .exe (npm global installs ship only ` +
      `.cmd/.ps1 shims on PATH), e.g. "%APPDATA%\\npm\\node_modules\\opencode-ai\\bin\\opencode.exe".`,
  );
}
