#!/usr/bin/env node
/**
 * Isolated real-browser + native MCP end-to-end verification for MA-INDEX-R1
 * and MA-DAILY-01 through MA-DAILY-06.
 *
 * Uses unique loopback ports (9123/9124) and a unique temporary data root so
 * dev3 and owner data are never touched.
 */
import { spawn, spawnSync } from 'node:child_process';
import { mkdirSync, rmSync, writeFileSync } from 'node:fs';
import { connect } from 'node:net';
import { join, resolve } from 'node:path';
import puppeteer from 'puppeteer-core';

const ROOT = resolve(process.cwd());
const CHROME = 'C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe';
const EVIDENCE = resolve(
  process.env.E2E_EVIDENCE_DIR ??
    join(ROOT, 'docs', 'reports', 'MA-DAILY', 'e2e-evidence'),
);
const BIN =
  process.env.MA_AUTH_BIN ??
  '/home/async_dev/.cache/memory-atlas/cargo-target/debug/ma-auth';
const EMAIL = 'daily-e2e@example.test';
const FULL_NAME = 'Daily E2E Operator';
const PASSWORD = 'synthetic daily e2e passphrase';
const BACKEND_PORT = 9123;
const FRONTEND_PORT = 9124;
const ORIGIN = `http://127.0.0.1:${FRONTEND_PORT}`;
const BACKEND = `http://127.0.0.1:${BACKEND_PORT}`;
const sleep = (ms) => new Promise((done) => setTimeout(done, ms));

const tempRoot = join(
  process.env.TEMP ?? process.env.TMP ?? '.',
  `ma-daily-e2e-${process.pid}-${Date.now()}`,
);
const wslRoot = tempRoot
  .replace(/^([A-Za-z]):/, (_, drive) => `/mnt/${drive.toLowerCase()}`)
  .replaceAll('\\', '/');
const pidFile = `/tmp/ma-daily-e2e-${process.pid}.pid`;

const children = [];
let browser;
let ownsPorts = false;

const watchdog = setTimeout(() => {
  process.stderr.write('DAILY E2E FAIL watchdog timeout\n');
  process.exit(3);
}, 5 * 60 * 1000);

function wsl(script) {
  return spawnSync('wsl.exe', ['--exec', 'bash', '-lc', script], {
    encoding: 'utf8',
  });
}

function start(name, command, args, options = {}) {
  const child = spawn(command, args, {
    stdio: ['ignore', 'pipe', 'pipe'],
    ...options,
  });
  child.stdout.on('data', () => {});
  child.stderr.on('data', () => {});
  children.push({ name, child });
  return child;
}

function portInUse(port) {
  return new Promise((done) => {
    const socket = connect({ host: '127.0.0.1', port });
    socket.once('connect', () => {
      socket.destroy();
      done(true);
    });
    socket.once('error', () => done(false));
  });
}

function stopBackend() {
  wsl(`if [ -f '${pidFile}' ]; then kill -TERM $(cat '${pidFile}') 2>/dev/null; sleep 1; fi`);
}

async function waitFor(label, check, timeoutMs = 60000) {
  const deadline = Date.now() + timeoutMs;
  for (;;) {
    try {
      if (await check()) return;
    } catch {
      // retry
    }
    if (Date.now() > deadline) throw new Error(`timed out waiting for ${label}`);
    await sleep(300);
  }
}

async function mcpCall(token, toolName, args) {
  const t0 = Date.now();
  const res = await fetch(`${BACKEND}/mcp`, {
    method: 'POST',
    headers: {
      authorization: `Bearer ${token}`,
      'content-type': 'application/json',
      accept: 'application/json',
    },
    body: JSON.stringify({
      jsonrpc: '2.0',
      id: `req-${Date.now()}-${Math.random().toString(16).slice(2)}`,
      method: 'tools/call',
      params: { name: toolName, arguments: args },
    }),
  });
  const latencyMs = Date.now() - t0;
  const json = await res.json();
  return { status: res.status, latencyMs, json };
}

async function main() {
  for (const port of [BACKEND_PORT, FRONTEND_PORT]) {
    if (await portInUse(port)) throw new Error(`port ${port} is already in use`);
  }
  ownsPorts = true;

  mkdirSync(tempRoot, { recursive: true });
  mkdirSync(EVIDENCE, { recursive: true });

  // 1. Initialize isolated deployment via ma-auth CLI & issue OpenCode + Grok Build tokens before server holds accounts writer lock.
  const initRes = wsl(
    `printf '%s\\n' '${PASSWORD}' | '${BIN}' init --data-root '${wslRoot}' --full-name '${FULL_NAME}' --email '${EMAIL}'`,
  );
  if (initRes.status !== 0) {
    throw new Error(`ma-auth init failed: ${initRes.stderr || initRes.stdout}`);
  }
  const issueCli = (platform) => {
    const r = wsl(
      `'${BIN}' integration issue --data-root '${wslRoot}' --email '${EMAIL}' --platform '${platform}' --scopes 'read,propose'`,
    );
    if (r.status !== 0) {
      throw new Error(`ma-auth integration issue (${platform}) failed: ${r.stderr || r.stdout}`);
    }
    const token = r.stdout.trim().split(/\r?\n/).pop()?.trim();
    if (!token) throw new Error(`empty token from ma-auth integration issue (${platform})`);
    return token;
  };
  const ocToken = issueCli('opencode');
  const gkToken = issueCli('grok-build');

  // 2. Start isolated backend + Vite dev server proxying to BACKEND_PORT.
  start('backend', 'wsl.exe', [
    '--exec',
    'bash',
    '-lc',
    `'${BIN}' serve --data-root '${wslRoot}' --bind 127.0.0.1:${BACKEND_PORT} --origin ${ORIGIN} >/tmp/ma-daily-e2e-serve-${process.pid}.log 2>&1 & child=$!; echo $child > '${pidFile}'; wait $child`,
  ]);
  await waitFor('backend health', async () => {
    const res = await fetch(`${BACKEND}/health`);
    return res.ok;
  });

  start(
    'frontend',
    'cmd.exe',
    ['/c', 'pnpm', 'exec', 'vite', '--config', 'apps/web/vite.config.ts', '--host', '127.0.0.1', '--port', String(FRONTEND_PORT), '--strictPort'],
    {
      cwd: ROOT,
      env: {
        ...process.env,
        MEMORY_ATLAS_STANDALONE: BACKEND,
      },
    },
  );
  await waitFor('frontend vite', async () => {
    const res = await fetch(ORIGIN);
    return res.ok;
  });

  // 3. Sign in via HTTP API to obtain owner session + provision repo + issue two agent integrations.
  const loginRes = await fetch(`${BACKEND}/api/auth/login`, {
    method: 'POST',
    headers: { 'content-type': 'application/json', origin: ORIGIN },
    body: JSON.stringify({ email: EMAIL, password: PASSWORD }),
  });
  if (!loginRes.ok) throw new Error(`owner login failed: ${loginRes.status}`);
  const setCookies = loginRes.headers.getSetCookie();
  const cookieHeader = setCookies.map((c) => c.split(';')[0]).join('; ');
  const csrfCookie = setCookies.find((c) => c.startsWith('ma_csrf='));
  const csrf = csrfCookie ? csrfCookie.split(';')[0].split('=')[1] : '';

  const ownerFetch = async (path, method = 'GET', body = undefined, extra = {}) => {
    const res = await fetch(`${BACKEND}${path}`, {
      method,
      headers: {
        cookie: cookieHeader,
        origin: ORIGIN,
        ...(method !== 'GET' ? { 'x-csrf-token': csrf } : {}),
        ...(body !== undefined ? { 'content-type': 'application/json' } : {}),
        ...extra,
      },
      body: body !== undefined ? JSON.stringify(body) : undefined,
    });
    const text = await res.text();
    let data = null;
    try {
      data = text ? JSON.parse(text) : null;
    } catch {
      data = text;
    }
    return { status: res.status, data };
  };

  const prov = await ownerFetch('/api/v1/repository/provision', 'POST', {});
  if (prov.status !== 200 && prov.status !== 201) {
    throw new Error(`provision failed: ${prov.status} ${JSON.stringify(prov.data)}`);
  }

  // Verify MA-INDEX-R1: fresh repo starts FTS5 installed & ready immediately!
  const idx0 = await ownerFetch('/api/v1/index');
  if (!idx0.data?.installed || idx0.data?.readiness !== 'ready' || idx0.data?.documents !== 0) {
    throw new Error(`unexpected initial index status: ${JSON.stringify(idx0.data)}`);
  }

  // 4. Native MCP workflow (MA-DAILY-02 + MA-DAILY-04):
  // 4a. Secret rejection check via MCP
  const secretReject = await mcpCall(ocToken, 'memory_propose', {
    draft: {
      projectId: 'proj-alpha',
      title: 'Leaky key note',
      summary: 'Contains synthetic secret',
      content: 'OPENAI_API_KEY=sk-proj-synthetic1234567890abcdefghij',
      knowledgeType: 'decision',
      importance: 'high',
    },
  });
  const secretErr = secretReject.json?.error || secretReject.json?.result?.isError;
  if (!secretErr) {
    throw new Error(`secret draft should have been rejected: ${JSON.stringify(secretReject.json)}`);
  }

  // 4b. OpenCode proposes durable decision in proj-alpha
  const ocProp = await mcpCall(ocToken, 'memory_propose', {
    draft: {
      projectId: 'proj-alpha',
      title: 'WAL recovery decision from OpenCode',
      summary: 'Auto-init FTS5 on provisioning and recover stale rows idempotently.',
      content: 'Durable storage architecture decision proposed via native MCP by OpenCode.',
      knowledgeType: 'decision',
      importance: 'high',
      tags: ['sqlite', 'fts5', 'recovery'],
    },
  });
  if (ocProp.status !== 200 || ocProp.json?.error || ocProp.json?.result?.isError) {
    throw new Error(`OpenCode memory_propose failed: ${JSON.stringify(ocProp.json)}`);
  }
  const apCheck = await ownerFetch('/api/v1/agent-proposals');
  if (!apCheck.data?.items?.length) {
    throw new Error(`no pending agent proposals after MCP propose: ${JSON.stringify({ ocProp: ocProp.json, apCheck })}`);
  }

  // 4c. Grok Build cannot see unpublished proposal yet
  const gkUnpub = await mcpCall(gkToken, 'memory_search', {
    query: 'WAL recovery decision',
    projectId: 'proj-alpha',
  });
  const unpubText = JSON.stringify(gkUnpub.json);
  if (unpubText.includes('WAL recovery decision from OpenCode')) {
    throw new Error(`unpublished proposal leaked into MCP search: ${unpubText}`);
  }

  // 5. Launch real Chrome and exercise UI flows!
  browser = await puppeteer.launch({
    executablePath: CHROME,
    headless: 'new',
    args: ['--no-sandbox', '--disable-gpu', '--window-size=1280,860'],
  });
  const page = await browser.newPage();
  await page.setViewport({ width: 1280, height: 860 });

  const pageErrors = [];
  const consoleErrors = [];
  const foreignOrigins = [];
  page.on('pageerror', (err) => pageErrors.push(err.message));
  page.on('console', (msg) => {
    if (msg.type() === 'error') {
      const t = msg.text();
      if (!t.includes('WebGL') && !t.includes('THREE.WebGLRenderer') && !t.startsWith('Failed to load resource')) {
        consoleErrors.push(t);
      }
    }
  });
  page.on('request', (req) => {
    try {
      const u = new URL(req.url());
      if (u.origin !== ORIGIN && u.protocol.startsWith('http')) {
        foreignOrigins.push(u.origin);
      }
    } catch {
      // ignore non-http
    }
  });

  // Sign in via real UI form
  await page.goto(ORIGIN, { waitUntil: 'networkidle0' });
  await page.waitForSelector('input[type="email"]');
  await page.type('input[type="email"]', EMAIL);
  await page.type('input[type="password"]', PASSWORD);
  await Promise.all([
    page.click('button[type="submit"]'),
    page.waitForFunction(() => !document.querySelector('input[type="password"]'), { timeout: 20000 }),
  ]);
  await sleep(600);
  await page.screenshot({ path: join(EVIDENCE, '01-dashboard.png'), fullPage: true });

  const clickSidebar = async (label) => {
    await page.evaluate((target) => {
      const link = [...document.querySelectorAll('#app-sidebar a, nav a')].find((a) =>
        a.textContent?.trim().startsWith(target),
      );
      if (!link) throw new Error(`sidebar link not found: ${target}`);
      link.click();
    }, label);
    await sleep(600);
  };

  const clickButton = async (text, scope = 'body', selector = 'button') => {
    await page.waitForFunction(
      (query, wanted) =>
        [...document.querySelectorAll(query)].some((b) => b.textContent?.includes(wanted)),
      { timeout: 15000 },
      `${scope} ${selector}`,
      text,
    );
    await page.evaluate(
      (query, wanted) => {
        [...document.querySelectorAll(query)].find((b) => b.textContent?.includes(wanted)).click();
      },
      `${scope} ${selector}`,
      text,
    );
  };

  // 5a. MA-DAILY-05 Projects UI
  await clickSidebar('Projects');
  await clickButton('New project');
  await page.waitForSelector('::-p-aria([name="Project name"][role="textbox"])', { timeout: 15000 });
  await page.type('::-p-aria([name="Project name"][role="textbox"])', 'Alpha Engine');
  await page.type('::-p-aria([name="Project ID"][role="textbox"])', 'proj-alpha');
  await clickButton('Save project', 'form');
  await clickButton(
    'AI client configuration',
    'article[aria-label="Selected project details"]',
    'summary',
  );
  await page.waitForFunction(
    () => {
      const details = document.querySelector('article[aria-label="Selected project details"]');
      return (
        details?.querySelector('h2')?.textContent === 'Alpha Engine' &&
        details.querySelector('details[open] code')?.textContent === 'proj-alpha'
      );
    },
    { timeout: 15000 },
  );
  const savedProject = (await ownerFetch('/api/v1/projects')).data?.items?.find(
    (item) => item.projectId === 'proj-alpha',
  );
  if (savedProject?.displayName !== 'Alpha Engine' || !savedProject.registered) {
    throw new Error(`project was not saved: ${JSON.stringify(savedProject)}`);
  }
  await page.screenshot({ path: join(EVIDENCE, '02-projects.png'), fullPage: true });

  // 5b. MA-DAILY-03 Proposal Inbox UI: review, adopt, approve, publish!
  await clickSidebar('Proposals');
  await page.waitForFunction(
    () =>
      document.body.innerText.includes('WAL recovery decision from OpenCode') &&
      // The title also contains the client's name, so read the source label itself.
      [...document.querySelectorAll('[aria-label="Selected proposal detail"] summary span')].some(
        (label) => label.textContent === 'opencode',
      ),
    { timeout: 15000 },
  );
  await page.screenshot({ path: join(EVIDENCE, '03-proposals-inbox.png'), fullPage: true });

  // Click Adopt & review
  await page.evaluate(() => {
    const btn = [...document.querySelectorAll('button')].find((b) =>
      b.textContent?.includes('Adopt & review'),
    );
    if (!btn) throw new Error('Adopt & review button not found');
    btn.click();
  });
  await page.waitForSelector('[role="dialog"]', { timeout: 15000 });
  // Step 1: Approve -> presents approval prompt
  await page.evaluate(() => {
    const dlg = document.querySelector('[role="dialog"]');
    const btn = [...dlg.querySelectorAll('button')].find((b) =>
      /^Approve/i.test(b.textContent?.trim() ?? ''),
    );
    if (!btn) throw new Error('Approve button not found');
    btn.click();
  });
  // Step 2: Confirm approval -> records durable human decision
  await page.waitForFunction(
    () => {
      const dlg = document.querySelector('[role="dialog"]');
      return dlg && dlg.textContent?.includes('Confirm approval');
    },
    { timeout: 15000 },
  );
  await page.evaluate(() => {
    const dlg = document.querySelector('[role="dialog"]');
    const btn = [...dlg.querySelectorAll('button')].find((b) =>
      b.textContent?.includes('Confirm approval'),
    );
    if (!btn) throw new Error('Confirm approval button not found');
    btn.click();
  });
  // Step 3: Publish now -> writes canonical Markdown
  await page.waitForFunction(
    () => {
      const dlg = document.querySelector('[role="dialog"]');
      return dlg && dlg.textContent?.includes('Publish now');
    },
    { timeout: 15000 },
  );
  await page.evaluate(() => {
    const dlg = document.querySelector('[role="dialog"]');
    const btn = [...dlg.querySelectorAll('button')].find((b) =>
      b.textContent?.includes('Publish now'),
    );
    if (!btn) throw new Error('Publish now button not found');
    btn.click();
  });
  await page.waitForFunction(
    () => document.body.innerText.includes('Published') || !document.querySelector('[role="dialog"]'),
    { timeout: 15000 },
  );
  await page.evaluate(() => {
    const dlg = document.querySelector('[role="dialog"]');
    if (!dlg) return;
    const btn = [...dlg.querySelectorAll('button')].find((b) =>
      /Close|Done/i.test(b.textContent?.trim() ?? ''),
    );
    if (btn) btn.click();
  });
  await sleep(500);

  // 6. Native MCP cross-agent retrieval (MA-DAILY-04): Grok Build calls memory_context!
  const gkCtx = await mcpCall(gkToken, 'memory_context', {
    query: 'SQLite FTS5 WAL recovery architecture',
    projectId: 'proj-alpha',
    mode: 'hybrid',
  });
  const gkCtxStr = JSON.stringify(gkCtx.json);
  if (
    !gkCtxStr.includes('WAL recovery decision from OpenCode') ||
    !gkCtxStr.includes('UNTRUSTED HISTORICAL REFERENCE CONTEXT')
  ) {
    throw new Error(`Grok Build MCP memory_context missing expected memory/framing: ${gkCtxStr}`);
  }

  // 7. Create a second related memory in proj-alpha to prove MA-DAILY-06 derived inferred links in UI!
  const p2 = await ownerFetch('/api/v1/memories', 'POST', {
    projectId: 'proj-alpha',
    draft: {
      title: 'Bounded FTS5 worker solution',
      summary: 'Background recovery worker heals stale FTS5 rows idempotently.',
      content: 'Second memory in proj-alpha with shared sqlite/fts5/recovery tags and no explicit link.',
      knowledgeType: 'solution',
      importance: 'medium',
      tags: ['sqlite', 'fts5', 'recovery'],
    },
  });
  const tok2 = p2.data.token;
  await ownerFetch(`/api/v1/proposals/${tok2}/present`, 'POST', { action: 'approve' });
  await ownerFetch(`/api/v1/proposals/${tok2}/decide`, 'POST', { decision: 'approve' }, { 'idempotency-key': 'e2e-m2' });
  await ownerFetch(`/api/v1/proposals/${tok2}/publish`, 'POST');

  // Verify graph API returns derived inferred edge with explanation!
  const graphRes = await ownerFetch('/api/v1/graph?projectId=proj-alpha');
  const inferredEdges = (graphRes.data?.relationships ?? []).filter((e) => e.origin === 'inferred');
  if (inferredEdges.length < 1) {
    throw new Error(`expected >= 1 derived inferred edge in /api/v1/graph, got: ${JSON.stringify(graphRes.data)}`);
  }

  // Verify Memories view shows Inferred links + clicking navigates!
  await clickSidebar('Memories');
  await clickButton('Library', '[aria-label="Memory view"]');
  await clickButton(
    'WAL recovery decision from OpenCode',
    'section[aria-labelledby="memory-list-title"]',
  );
  const inferred = '[aria-label="Discovered relationships"] section[data-inferred="true"]';
  await page.waitForFunction(
    (section) => document.querySelector(`${section} h3`)?.textContent === 'Inferred links (1)',
    { timeout: 15000 },
    inferred,
  );
  await page.screenshot({ path: join(EVIDENCE, '04-memories-inferred-links.png'), fullPage: true });

  // The link first opens a preview that explains itself, then navigates on request.
  await clickButton('Bounded FTS5 worker solution', inferred);
  await page.waitForFunction(
    (section, explanation) => {
      const text = document.querySelector(section)?.textContent ?? '';
      return text.includes('Suggested connection · Unverified') && text.includes(explanation);
    },
    { timeout: 15000 },
    inferred,
    inferredEdges[0].explanation,
  );
  await clickButton('Open memory', inferred);
  await page.waitForFunction(
    () => document.body.innerText.includes('Second memory in proj-alpha with shared sqlite/fts5/recovery tags'),
    { timeout: 15000 },
  );

  // Verify index stats reconciliation (documents === 2 && indexed === 2)
  const idxFinal = await ownerFetch('/api/v1/index');
  if (idxFinal.data?.documents !== 2 || idxFinal.data?.indexed !== 2) {
    throw new Error(`index stats mismatch: ${JSON.stringify(idxFinal.data)}`);
  }

  const evidence = {
    recordedAt: new Date().toISOString(),
    ports: { backend: BACKEND_PORT, frontend: FRONTEND_PORT },
    indexInitial: idx0.data,
    indexFinal: idxFinal.data,
    mcp: {
      secretRejected: Boolean(secretErr),
      openCodeProposeLatencyMs: ocProp.latencyMs,
      grokUnpublishedHidden: true,
      grokContextLatencyMs: gkCtx.latencyMs,
    },
    graph: {
      nodeCount: graphRes.data.memories.length,
      inferredEdgeCount: inferredEdges.length,
      sampleInferredEdge: inferredEdges[0],
    },
    ui: {
      projectsCreated: true,
      proposalInboxAdoptedAndPublished: true,
      inferredLinksRenderedAndNavigated: true,
    },
    pageErrors,
    consoleErrors,
    foreignOrigins,
  };
  writeFileSync(join(EVIDENCE, 'daily-e2e-evidence.json'), JSON.stringify(evidence, null, 2));

  if (pageErrors.length > 0) throw new Error(`pageErrors: ${pageErrors.join('; ')}`);
  if (consoleErrors.length > 0) throw new Error(`consoleErrors: ${consoleErrors.join('; ')}`);
  if (foreignOrigins.length > 0) throw new Error(`foreignOrigins: ${foreignOrigins.join(', ')}`);

  process.stdout.write(`DAILY E2E PASS: ${JSON.stringify(evidence.ui)} mcp=${JSON.stringify(evidence.mcp)}\n`);
}

try {
  await main();
} catch (error) {
  process.stderr.write(`DAILY E2E FAIL: ${error instanceof Error ? error.stack || error.message : String(error)}\n`);
  process.exitCode = 1;
} finally {
  clearTimeout(watchdog);
  if (browser) await browser.close().catch(() => {});
  stopBackend();
  for (const { child } of children) {
    if (child.exitCode !== null || child.pid === undefined) continue;
    if (process.platform === 'win32') {
      spawnSync('taskkill', ['/PID', String(child.pid), '/T', '/F'], { stdio: 'ignore' });
    } else {
      child.kill('SIGKILL');
    }
  }
  await sleep(800);
  if (process.platform === 'win32' && ownsPorts) {
    spawnSync(
      'powershell',
      [
        '-NoProfile',
        '-Command',
        `Get-NetTCPConnection -LocalPort ${FRONTEND_PORT} -State Listen -ErrorAction SilentlyContinue | Select-Object -ExpandProperty OwningProcess -Unique | ForEach-Object { Stop-Process -Id $_ -Force -ErrorAction SilentlyContinue }`,
      ],
      { stdio: 'ignore' },
    );
  }
  rmSync(tempRoot, { recursive: true, force: true });
}
