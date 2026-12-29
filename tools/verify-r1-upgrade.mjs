#!/usr/bin/env node
/**
 * Isolated rehearsal of the dev3 upgrade and rollback for MA-DAILY-R1 (R1-06, R1-07).
 *
 * Creates data with the PRIOR ma-auth binary, stops it the way an untracked
 * server must be stopped, backs up, starts the CURRENT build with start-dev.ps1,
 * and checks accounts, tokens, memories, search and Markdown bytes. It then
 * restores the backup to a new root and serves it with the prior binary.
 *
 * MA_PRIOR_BIN must be a WSL path to the prior binary. Uses ports 9313 / 9303 /
 * 14420 / 11535 and a temporary data root. Never touches live dev3.
 */
import { spawn, spawnSync } from 'node:child_process';
import { writeFileSync } from 'node:fs';
import { join, resolve } from 'node:path';

const ROOT = resolve(process.cwd());
const NEW_BIN = '/home/async_dev/.cache/memory-atlas/cargo-target/debug/ma-auth';
const OLD_BIN = process.env.MA_PRIOR_BIN;
if (!OLD_BIN) throw new Error('MA_PRIOR_BIN is required');
const PORT = 9313;
const FRONTEND = 9303;
const ORIGIN = `http://127.0.0.1:${FRONTEND}`;
const BACKEND = `http://127.0.0.1:${PORT}`;
const EMAIL = 'r1-upgrade@example.test';
const PASSWORD = 'synthetic r1 upgrade passphrase';
const base = `/tmp/ma-r1-upg-${process.pid}`;
const dataRoot = `${base}/data`;
const START_DEV = join(ROOT, 'tools', 'start-dev.ps1');
const evidence = { recordedAt: new Date().toISOString(), checks: {}, timingsMs: {} };

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const wsl = (script) =>
  spawnSync('wsl.exe', ['-d', 'Ubuntu-24.04', '--exec', 'bash', '-c', script], { encoding: 'utf8' });
function must(label, script) {
  const res = wsl(script);
  if (res.status !== 0) throw new Error(`${label} failed (${res.status}): ${res.stderr || res.stdout}`);
  return res.stdout.trim();
}
function check(name, ok, detail) {
  evidence.checks[name] = { ok: Boolean(ok), detail };
  process.stdout.write(`${ok ? 'ok  ' : 'FAIL'} ${name}${detail === undefined ? '' : ` ${JSON.stringify(detail)}`}\n`);
}
async function until(label, fn, timeoutMs) {
  const start = Date.now();
  while (Date.now() - start < timeoutMs) {
    try {
      if (await fn()) return Date.now() - start;
    } catch {
      // Keep polling until the deadline.
    }
    await sleep(250);
  }
  throw new Error(`timed out waiting for ${label}`);
}
const healthy = async () => (await fetch(`${BACKEND}/ready`)).ok;
const startDev = (...args) => ['-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', START_DEV, ...args];

/** Serves with no state file. Live dev3 is in the same position. */
function serveUntracked(bin, root) {
  const log = `${base}/serve.log`;
  spawn(
    'wsl.exe',
    ['-d', 'Ubuntu-24.04', '--exec', 'bash', '-c',
      `'${bin}' serve --data-root '${root}' --bind 127.0.0.1:${PORT} --origin ${ORIGIN} >'${log}' 2>&1 & echo $! > '${base}/serve.pid'; wait`],
    { stdio: 'ignore' },
  );
}
/** The documented graceful stop for an untracked server. */
async function stopUntracked() {
  const start = Date.now();
  must('sigterm', `kill -TERM $(cat '${base}/serve.pid')`);
  await until('old server exit', () => wsl(`kill -0 $(cat '${base}/serve.pid')`).status !== 0, 20000);
  return { ms: Date.now() - start, log: must('log', `tail -n 1 '${base}/serve.log'`) };
}

async function session() {
  let cookie = '';
  let csrf = '';
  const request = async (method, path, body, extra = {}) => {
    const headers = { origin: ORIGIN, accept: 'application/json', ...extra };
    if (cookie) headers.cookie = cookie;
    if (csrf) headers['x-csrf-token'] = csrf;
    if (body !== undefined) headers['content-type'] = 'application/json';
    const res = await fetch(`${BACKEND}${path}`, {
      method, headers, body: body === undefined ? undefined : JSON.stringify(body),
    });
    const set = res.headers.getSetCookie();
    if (set.length > 0) {
      cookie = set.map((entry) => entry.split(';')[0]).join('; ');
      csrf = /ma_csrf=([^;]+)/.exec(cookie)?.[1] ?? csrf;
    }
    const text = await res.text();
    if (!res.ok) throw new Error(`${method} ${path} -> ${res.status} ${text}`);
    return text ? JSON.parse(text) : null;
  };
  await request('POST', '/api/auth/login', { email: EMAIL, password: PASSWORD });
  return request;
}
async function publish(request, index, extra = {}) {
  const proposal = await request('POST', '/api/v1/memories', {
    draft: {
      title: `Upgrade memory ${index}`, summary: 'Written by the prior binary.',
      content: `The billing exporter ${index} writes invoices before midnight. upgradetoken${index}`,
      knowledgeType: 'lesson', importance: 'medium', tags: ['upgrade'], ...extra,
    },
  });
  await request('POST', `/api/v1/proposals/${proposal.token}/present`, { action: 'approve' });
  await request('POST', `/api/v1/proposals/${proposal.token}/decide`, { decision: 'approve' },
    { 'idempotency-key': `upgrade-${index}` });
  await request('POST', `/api/v1/proposals/${proposal.token}/publish`);
}
async function mcp(token, name, args) {
  const res = await fetch(`${BACKEND}/mcp`, {
    method: 'POST',
    headers: { authorization: `Bearer ${token}`, 'content-type': 'application/json', accept: 'application/json' },
    body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'tools/call', params: { name, arguments: args } }),
  });
  return { status: res.status, text: await res.text() };
}
const markdown = (root) =>
  must('hash markdown', `cd '${root}' && find . -name '*.md' -type f -print0 | sort -z | xargs -0 sha256sum`);
const titles = (list) => list.items.map((item) => item.title).sort().join('|');

async function main() {
  let stack = null;
  try {
    must('mkdir', `mkdir -p '${dataRoot}'`);
    if (wsl(`grep -qa lancedb '${NEW_BIN}'`).status !== 0) throw new Error('current ma-auth lacks vector-index');
    evidence.priorSha256 = must('hash', `sha256sum '${OLD_BIN}' | cut -c1-64`);
    evidence.currentSha256 = must('hash', `sha256sum '${NEW_BIN}' | cut -c1-64`);
    check('binariesDiffer', evidence.priorSha256 !== evidence.currentSha256);

    must('init', `printf '%s\\n' '${PASSWORD}' | '${OLD_BIN}' init --data-root '${dataRoot}' --full-name 'R1 Upgrade' --email '${EMAIL}'`);
    const token = must('issue', `'${OLD_BIN}' integration issue --data-root '${dataRoot}' --email '${EMAIL}' --platform opencode --scopes read,propose`).split('\n').pop().trim();
    serveUntracked(OLD_BIN, dataRoot);
    await until('prior server', healthy, 45000);
    const before = await session();
    await before('POST', '/api/v1/repository/provision', {});
    for (let index = 1; index <= 3; index += 1) await publish(before, index);
    const titlesBefore = titles(await before('GET', '/api/v1/memories?limit=100'));
    const markdownBefore = markdown(dataRoot);
    check('priorDataCreated', titlesBefore.split('|').length === 3 && markdownBefore.length > 0, titlesBefore);

    const refused = spawnSync('powershell.exe', startDev('-BackendPort', String(PORT), '-Stop'), { encoding: 'utf8' });
    check('scriptedStopRefusesUntracked', refused.status === 1 && /refusing to kill/.test(refused.stdout + refused.stderr));
    const stopped = await stopUntracked();
    evidence.timingsMs.gracefulStop = stopped.ms;
    check('priorServerStoppedGracefully', /stopped/.test(stopped.log), stopped.log);

    must('backup', `'${NEW_BIN}' backup --data-root '${dataRoot}' --out '${base}/backup'`);
    check('backupVerified', wsl(`'${NEW_BIN}' verify-backup --backup '${base}/backup'`).status === 0);

    const started = Date.now();
    stack = spawn('powershell.exe', startDev(
      '-DataRoot', dataRoot, '-BackendPort', String(PORT), '-FrontendPort', String(FRONTEND),
      '-WorkerPort', '14420', '-RelayPort', '11535', '-WithFrontend',
    ), { stdio: 'ignore' });
    await until('upgraded stack', async () => (await healthy()) && (await fetch(ORIGIN)).ok, 180000);
    evidence.timingsMs.upgradedStart = Date.now() - started;

    const after = await session();
    check('passwordStillWorks', true);
    check('memoriesPreserved', titles(await after('GET', '/api/v1/memories?limit=100')) === titlesBefore);
    const keyword = await mcp(token, 'memory_search', { query: 'upgradetoken2', mode: 'keyword' });
    check('priorTokenAndKeywordSearch', keyword.status === 200 && keyword.text.includes('Upgrade memory 2'));
    evidence.timingsMs.semanticCatchUp = await until('semantic catch-up', async () => {
      const hit = await mcp(token, 'memory_search', { query: 'when are customer bills produced', mode: 'semantic' });
      return hit.text.includes('Upgrade memory');
    }, 120000);
    check('historicalMemoriesIndexedSemantically', true);
    await publish(after, 4);
    check('writesWorkAfterUpgrade', titles(await after('GET', '/api/v1/memories?limit=100')).includes('Upgrade memory 4'));
    const markdownAfter = markdown(dataRoot);
    check('historicalMarkdownUnchanged', markdownBefore.split('\n').every((line) => markdownAfter.includes(line)));

    const stop = spawnSync('powershell.exe', startDev('-BackendPort', String(PORT), '-Stop'), { encoding: 'utf8' });
    check('upgradedStackStops', stop.status === 0);
    stack = null;

    must('restore', `'${NEW_BIN}' restore --backup '${base}/backup' --data-root '${base}/restored'`);
    serveUntracked(OLD_BIN, `${base}/restored`);
    await until('rolled back server', healthy, 45000);
    const rolledBack = await session();
    check('rollbackServesOriginalData', titles(await rolledBack('GET', '/api/v1/memories?limit=100')) === titlesBefore);
    const vite = spawn('pnpm', ['dev', '--host', '127.0.0.1', '--port', String(FRONTEND), '--strictPort'], {
      shell: true, stdio: 'ignore', env: { ...process.env, MEMORY_ATLAS_STANDALONE: BACKEND },
    });
    try {
      await until('rolled back web UI', async () => (await fetch(`${ORIGIN}/api/auth/me`)).status === 401, 45000);
      check('rollbackWebUiReachesBackend', true);
    } finally {
      spawnSync('taskkill', ['/PID', String(vite.pid), '/T', '/F']);
    }
    check('rollbackMarkdownIdentical', markdown(`${base}/restored`) === markdownBefore);
    await stopUntracked();
  } catch (error) {
    check('completed', false, String(error?.message ?? error));
  } finally {
    if (stack) spawnSync('powershell.exe', startDev('-BackendPort', String(PORT), '-Stop'));
    wsl(`[ -f '${base}/serve.pid' ] && kill -KILL $(cat '${base}/serve.pid') 2>/dev/null; rm -rf '${base}'`);
  }
  evidence.verdict = Object.values(evidence.checks).every((entry) => entry.ok) ? 'PASS' : 'FAIL';
  writeFileSync(join(ROOT, 'docs', 'reports', 'MA-DAILY-R1', 'r1-upgrade-evidence.json'), JSON.stringify(evidence, null, 2));
  process.stdout.write(`VERDICT=${evidence.verdict} ${JSON.stringify(evidence.timingsMs)}\n`);
  if (evidence.verdict !== 'PASS') process.exitCode = 1;
}

await main();
