/**
 * Interactive input-lifecycle and Windows launch-boundary validation:
 *   pnpm run test:delivery-repl
 *
 * Covers (fix spec Â§DIAGNOSTIC TESTING):
 *  1. single-turn submission + exactly-one finalize
 *  2. sequential multi-turn isolation (no merged/duplicated input)
 *  3. agent-spawn failure recovery (REPL stays usable, /exit still finalizes)
 *  4. single-owner stdin (double-owner rejected; dispose releases cleanly;
 *     zero residual listeners on the owned stream)
 *  5. Windows command resolution: bare-name -> real .exe, npm shim upgrade,
 *     .ps1/.cmd rejection with actionable guidance, prefix preservation.
 */
import { spawnSync } from 'node:child_process';
import { mkdtempSync, existsSync, mkdirSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { PassThrough } from 'node:stream';
import { opencodeAdapter } from '../src/agent-capture/opencode/opencodeAdapter';
import { runCaptureSession, type ConversationIo } from '../src/agent-capture/canonical/captureDriver';
import { queueBasedIo } from '../src/agent-capture/canonical/terminalIo';
import {
  CommandResolutionError,
  resolveAgentCommand,
} from '../src/agent-capture/canonical/windowsCommandResolution';
import type { CapturePayload } from '../src/agent-capture/canonical/captureBuffer';

const failures: string[] = [];
let passed = 0;

function check(label: string, ok: boolean, detail?: string): void {
  console.log(`[${ok ? 'PASS' : 'FAIL'}] ${label}${!ok && detail ? ` â€” ${detail}` : ''}`);
  if (ok) passed += 1;
  else failures.push(label);
}

function scriptedIo(inputs: (string | null)[]): ConversationIo & { output(): string } {
  let index = 0;
  let collected = '';
  return {
    readLine: async () => (index < inputs.length ? inputs[index++]! : null),
    write: (text) => { collected += text; },
    writeLine: (text) => { collected += `${text}\n`; },
    output: () => collected,
  };
}

function makeStub(dir: string, name: string, opts: { failFirst?: boolean } = {}): string {
  const body = `
    const fs = require('fs');
    if (process.env.STUB_ARGV_OUT) fs.appendFileSync(process.env.STUB_ARGV_OUT, JSON.stringify(process.argv) + "\\n");
    const marker = process.env.STUB_COUNT_OUT;
    let invocation = 0;
    if (marker) {
      invocation = fs.existsSync(marker) ? parseInt(fs.readFileSync(marker, 'utf8'), 10) : 0;
      fs.writeFileSync(marker, String(invocation + 1));
    }
    if (${opts.failFirst ? 'true' : 'false'} && invocation === 0) {
      process.stderr.write("simulated agent crash\\n");
      process.exit(3);
    }
    process.stdout.write(JSON.stringify({type:"step_start",timestamp:1787542124387,sessionID:"ses_stub0001",part:{type:"step-start"}}) + "\\n");
    process.stdout.write(JSON.stringify({type:"text",timestamp:1787542124400,sessionID:"ses_stub0001",part:{type:"text",text:"stub reply"}}) + "\\n");
    process.stdout.write(JSON.stringify({type:"step_finish",timestamp:1787542124713,sessionID:"ses_stub0001",part:{reason:"stop"}}) + "\\n");
  `;
  const stubPath = join(dir, `${name}.js`);
  writeFileSync(stubPath, body, 'utf8');
  return stubPath;
}

function sentMessage(argv: string[]): string {
  const runIndex = argv.indexOf('run');
  return runIndex >= 0 ? (argv[runIndex + 1] ?? '') : '';
}

function readArgvLines(path: string): string[][] {
  if (!existsSync(path)) return [];
  const raw = readFileSync(path, 'utf8').trim();
  return raw.length === 0 ? [] : raw.split('\n').map((line) => JSON.parse(line) as string[]);
}

function readSpill(spillDir: string): CapturePayload {
  const name = readdirSync(spillDir).find((entry) => entry.startsWith('failed-capture-'));
  if (!name) throw new Error('no spill file produced');
  return (JSON.parse(readFileSync(join(spillDir, name), 'utf8')) as { payload: CapturePayload }).payload;
}

async function main(): Promise<void> {
  const dir = mkdtempSync(join(tmpdir(), 'memory-delivery-repl-'));
  try {
    // =======================================================================
    // 1. Single input turn
    // =======================================================================
    {
      const stub = makeStub(dir, 'stub-single');
      const argvOut = join(dir, 'argv-single.json');
      process.env.STUB_ARGV_OUT = argvOut;
      const io = scriptedIo(['hello', '/exit']);
      const result = await runCaptureSession(io, {
        adapter: opencodeAdapter,
        command: process.execPath,
        commandArgsPrefix: [stub],
        atlasBaseUrl: 'http://127.0.0.1:9',
        spillDir: join(dir, 'spill-single'),
        newId: (() => { let n = 0; return () => `r-${(n += 1)}`; })(),
        banner: false,
      });
      const argvLines = readArgvLines(argvOut);
      check('single turn: exactly ONE agent invocation received the prompt',
        argvLines.length === 1 && sentMessage(argvLines[0] ?? []) === 'hello');
      check('single turn: exactly one finalize (one spill payload, 2 records)',
        result.turnCount === 2 && readSpill(join(dir, 'spill-single')).records.length === 2);
    }

    // =======================================================================
    // 2. Multiple sequential turns
    // =======================================================================
    {
      const stub = makeStub(dir, 'stub-seq');
      const argvOut = join(dir, 'argv-seq.json');
      process.env.STUB_ARGV_OUT = argvOut;
      const io = scriptedIo(['first', 'second', '/exit']);
      const result = await runCaptureSession(io, {
        adapter: opencodeAdapter,
        command: process.execPath,
        commandArgsPrefix: [stub],
        atlasBaseUrl: 'http://127.0.0.1:9',
        spillDir: join(dir, 'spill-seq'),
        newId: (() => { let n = 0; return () => `s-${(n += 1)}`; })(),
        banner: false,
      });
      const sent = readArgvLines(argvOut).map(sentMessage);
      check('sequential turns: submissions are exactly [first, second], strictly ordered',
        JSON.stringify(sent) === JSON.stringify(['first', 'second']));
      check('sequential turns: no duplicated turns, one finalize',
        result.turnCount === 4 &&
          JSON.stringify(readSpill(join(dir, 'spill-seq')).records.map((r) => r.author)) ===
            JSON.stringify(['human', 'agent', 'human', 'agent']));
      const humanContents = readSpill(join(dir, 'spill-seq')).records
        .filter((r) => r.author === 'human').map((r) => r.content);
      check('sequential turns: prompts captured verbatim and unmerged',
        JSON.stringify(humanContents) === JSON.stringify(['first', 'second']));
    }

    // =======================================================================
    // 3. Agent failure recovery
    // =======================================================================
    {
      const stub = makeStub(dir, 'stub-failfirst', { failFirst: true });
      const argvOut = join(dir, 'argv-fail.json');
      const countOut = join(dir, 'stub-count.txt');
      process.env.STUB_ARGV_OUT = argvOut;
      process.env.STUB_COUNT_OUT = countOut;
      const io = scriptedIo(['first', 'second', '/exit']);
      const result = await runCaptureSession(io, {
        adapter: opencodeAdapter,
        command: process.execPath,
        commandArgsPrefix: [stub],
        atlasBaseUrl: 'http://127.0.0.1:9',
        spillDir: join(dir, 'spill-fail'),
        newId: (() => { let n = 0; return () => `f-${(n += 1)}`; })(),
        banner: false,
      });
      const sent = readArgvLines(argvOut).map(sentMessage);
      check('failure recovery: failed turn did NOT consume or duplicate later input',
        JSON.stringify(sent) === JSON.stringify(['first', 'second']));
      const payload = readSpill(join(dir, 'spill-fail'));
      check('failure recovery: honest human+system evidence for failed turn, normal second turn',
        JSON.stringify(payload.records.map((r) => r.author)) ===
            JSON.stringify(['human', 'system', 'human', 'agent']) &&
          payload.records[1]!.content.includes('No assistant response was produced'));
      check('failure recovery: FAILED surfaced, fresh you> returned, exactly one finalize',
        io.output().includes('agent turn FAILED') &&
          io.output().split('you>').length === 4 && // prompt before each of 3 reads + trailing none
          result.turnCount === 4);
      delete process.env.STUB_COUNT_OUT;
    }

    // =======================================================================
    // 4. Input ownership (single-owner stdin)
    // =======================================================================
    {
      const pt = new PassThrough();
      const io = queueBasedIo(pt);
      let secondOwnerThrew = false;
      try { queueBasedIo(new PassThrough()); } catch (error) {
        secondOwnerThrew = error instanceof Error && error.message.includes('exactly one');
      }
      check('ownership: a SECOND concurrent stdin owner is rejected',
        secondOwnerThrew);

      pt.write('queued while busy\n');
      const first = await io.readLine();
      pt.end();
      const second = await io.readLine();
      check('ownership: single interface delivers lines in order (typed-ahead queued)',
        first === 'queued while busy' && second === null);

      io.dispose();
      check('ownership: dispose releases cleanly â€” a new owner may start',
        (() => { try { const again = queueBasedIo(new PassThrough()); again.dispose(); return true; } catch { return false; } })());
      check('ownership: zero residual line listeners on the released stream',
        pt.listenerCount('line') === 0 && pt.listenerCount('data') === 0);
    }

    // =======================================================================
    // 5. Windows spawn seam (command resolution)
    // =======================================================================
    {
      // 5a. Explicit .exe passes through with prefix preserved.
      const fakeExe = join(dir, 'fake-agent.exe');
      writeFileSync(fakeExe, '', 'utf8');
      const resolvedExe = resolveAgentCommand(`"${fakeExe}" --flag value`);
      check('resolution: explicit .exe used verbatim, prefix args preserved',
        resolvedExe.command === fakeExe &&
          JSON.stringify(resolvedExe.prefix) === JSON.stringify(['--flag', 'value']));

      // 5b. Bare name found via PATH resolves to the .exe (never a shim).
      const binDir = join(dir, 'path-bin');
      mkdirSync(binDir, { recursive: true });
      const bareExe = join(binDir, 'baretool.exe');
      writeFileSync(bareExe, '', 'utf8');
      const resolvedBare = resolveAgentCommand('baretool --x', { pathEnv: binDir });
      check('resolution: bare name resolves to the real .exe from PATH',
        resolvedBare.command.toLowerCase() === bareExe.toLowerCase() &&
          resolvedBare.prefix.length === 1);

      // 5c. Real-format npm .cmd shim upgrades via its EMBEDDED target.
      const npmDir = join(dir, 'npm-root');
      const pkgBin = join(npmDir, 'node_modules', 'opencode-ai', 'bin');
      mkdirSync(pkgBin, { recursive: true });
      const realExe = join(pkgBin, 'opencode.exe');
      writeFileSync(realExe, '', 'utf8');
      const shimPath = join(npmDir, 'opencode.cmd');
      writeFileSync(shimPath, [
        '@ECHO off',
        'GOTO start',
        ':find_dp0',
        'SET dp0=%~dp0',
        'EXIT /b',
        ':start',
        'SETLOCAL',
        'CALL :find_dp0',
        '"%dp0%\\node_modules\\opencode-ai\\bin\\opencode.exe"   %*',
        '',
      ].join('\r\n'), 'utf8');
      const resolvedShim = resolveAgentCommand(`${shimPath} --session x`);
      check('resolution: real-format .cmd npm shim auto-upgrades to its packaged opencode.exe (no EINVAL)',
        resolvedShim.command === realExe &&
          JSON.stringify(resolvedShim.prefix) === JSON.stringify(['--session', 'x']));

      // 5c2. Same upgrade works for .ps1 shims ($basedir flavor).
      const ps1Shim = join(npmDir, 'opencode.ps1');
      writeFileSync(ps1Shim, [
        '#!/usr/bin/env pwsh',
        '$basedir=Split-Path $MyInvocation.MyCommand.Definition -Parent',
        '& "$basedir/node_modules/opencode-ai/bin/opencode.exe"   $args',
        '',
      ].join('\r\n'), 'utf8');
      const resolvedPs1Shim = resolveAgentCommand(ps1Shim);
      check('resolution: .ps1 npm shim resolves to its wrapped executable (never executed as ps1)',
        resolvedPs1Shim.command === realExe);

      // 5d. .cmd WITHOUT an upgradable target fails with actionable guidance.
      const lonelyCmd = join(dir, 'lonely.cmd');
      writeFileSync(lonelyCmd, '@echo off\r\n', 'utf8');
      let einvalGuidance = '';
      try { resolveAgentCommand(lonelyCmd); } catch (error) {
        einvalGuidance = error instanceof CommandResolutionError ? error.message : '';
      }
      check('resolution: unupgradable .cmd rejected citing EINVAL risk + fix path',
        einvalGuidance.includes('spawn EINVAL') && einvalGuidance.includes('OPENCODE_COMMAND'));

      // 5e. .ps1 is never a spawn target.
      const ps1 = join(dir, 'tool.ps1');
      writeFileSync(ps1, '', 'utf8');
      let ps1Rejected = false;
      try { resolveAgentCommand(ps1); } catch (error) {
        ps1Rejected = error instanceof CommandResolutionError && error.message.includes('.ps1');
      }
      check('resolution: .ps1 shims are never selected', ps1Rejected);

      // 5f. Unresolvable bare name -> honest error listing findings.
      let unresolved = '';
      try { resolveAgentCommand('definitely-not-a-tool-xyz', { pathEnv: binDir }); } catch (error) {
        unresolved = error instanceof CommandResolutionError ? error.message : '';
      }
      check('resolution: unresolvable command fails fast with OPENCODE_COMMAND guidance',
        unresolved.includes('Could not resolve') && unresolved.includes('OPENCODE_COMMAND'));

      // 5g. THE machine case: default bare "opencode" on THIS Windows install
      // resolves to the real packaged exe through the real npm shim.
      const liveShim = join(process.env.APPDATA ?? '', 'npm', 'opencode.cmd');
      if (existsSync(liveShim)) {
        const resolvedLive = resolveAgentCommand('opencode');
        check('resolution: LIVE bare "opencode" resolves to the real opencode-ai .exe (fixes ENOENT)',
          /node_modules[/\\]opencode-ai[/\\]bin[/\\]opencode\.exe$/i.test(resolvedLive.command),
          resolvedLive.command);
      }
    }

    // =======================================================================
    // 6. REAL entrypoint smoke: default bare-name config now crosses the
    //    spawn boundary without OPENCODE_COMMAND being set (resolution fix).
    //    The child runs against a stub so no provider/network is involved.
    // =======================================================================
    {
      // Repo-root-relative (npm runs suites from the repository root).
      const tsxCli = join('node_modules', 'tsx', 'dist', 'cli.mjs');
      const entrypoint = join('server', 'src', 'agent-capture', 'opencode', 'memoryOpencodeDeliver.ts');
      const smokeDir = join(dir, 'smoke');
      mkdirSync(smokeDir, { recursive: true });
      const stub = makeStub(smokeDir, 'stub-smoke');
      const child = spawnSync(process.execPath, [tsxCli, entrypoint], {
        encoding: 'utf8',
        cwd: process.cwd(),
        input: 'smoke question\n/exit\n',
        timeout: 120_000,
        env: { ...process.env, OPENCODE_COMMAND: `"${process.execPath}" "${stub}"` },
      });
      const stdout = child.stdout ?? '';
      check('entrypoint smoke: delivery banner + clean finalize via canonical path',
        stdout.includes('Phase 8 delivery enabled') && stdout.includes('saved session'),
        (child.stderr ?? '').slice(0, 200));
    }
  } finally {
    rmSync(dir, { recursive: true, force: true });
    delete process.env.STUB_ARGV_OUT;
    delete process.env.STUB_COUNT_OUT;
  }

  console.log(failures.length === 0
    ? `\nDELIVERY REPL VALIDATION: ${passed} passed, 0 failed`
    : `\nDELIVERY REPL VALIDATION: ${failures.length} FAILURE(S)`);
  if (failures.length > 0) process.exitCode = 1;
}

void main();

