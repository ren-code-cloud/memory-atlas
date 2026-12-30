#!/usr/bin/env node
/**
 * MVP-02C real-browser end-to-end flow.
 *
 * Starts an isolated standalone Rust runtime (WSL) and the Vite dev server,
 * drives Chrome through the real application, and records screenshots plus
 * console, network, and step-level timing evidence. It never touches the
 * owner's deployment: unique ports and a unique temporary data root are used,
 * and everything is stopped and removed at the end (including on watchdog
 * timeout).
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
    join(ROOT, 'docs', 'implementation', 'mvp-02c-evidence'),
);
const BIN =
  process.env.MA_AUTH_BIN ??
  '/home/async_dev/.cache/memory-atlas/cargo-target/debug/ma-auth';
const EMAIL = 'e2e@example.test';
const PASSWORD = 'synthetic e2e passphrase';
const BACKEND_PORT = 9113;
const FRONTEND_PORT = 9103;
const HARDWARE_GPU = process.env.E2E_HARDWARE_GPU === '1';
const ORIGIN = `http://127.0.0.1:${FRONTEND_PORT}`;
const sleep = (ms) => new Promise((done) => setTimeout(done, ms));

const DATA_ROOT_MODE =
  process.env.E2E_DATA_ROOT_MODE === 'win-temp' ? 'win-temp' : 'wsl-tmp';
const tempRoot =
  DATA_ROOT_MODE === 'win-temp'
    ? join(
        process.env.TEMP ?? process.env.TMP ?? '.',
        `mvp02c-e2e-${process.pid}-${Date.now()}`,
      )
    : null;
const wslRoot =
  DATA_ROOT_MODE === 'wsl-tmp'
    ? `/tmp/mvp02c-e2e-${process.pid}-${Date.now()}`
    : tempRoot
        .replace(/^([A-Za-z]):/, (_, drive) => `/mnt/${drive.toLowerCase()}`)
        .replaceAll('\\', '/');
const pidFile = `/tmp/mvp02c-e2e-${process.pid}.pid`;
const serveLogFile = `/tmp/mvp02c-serve-${process.pid}.log`;

const runStartedAt = Date.now();
const children = [];
const stepTimings = [];
const apiTimings = [];
let browser;
let exits = 0;
let currentStep = 'startup';
let currentSubStep = '';
let teardownPromise = null;
let ownsPorts = false;

function wsl(script) {
  // Not `--`: that form expands $child and $pid to nothing before bash runs, which
  // left the pid file empty and made every stop a silent no-op.
  return spawnSync('wsl.exe', ['-d', 'Ubuntu-24.04', '--exec', 'bash', '-lc', script], {
    encoding: 'utf8',
  });
}

function summarizeApiTimings() {
  if (apiTimings.length === 0) {
    return {
      count: 0,
      status503Count: 0,
      totalMs: 0,
      p50Ms: 0,
      p95Ms: 0,
      maxMs: 0,
      slowest: [],
    };
  }
  const sortedDurations = apiTimings
    .map((entry) => entry.durationMs)
    .sort((a, b) => a - b);
  const percentile = (p) => {
    const idx = Math.min(
      sortedDurations.length - 1,
      Math.max(0, Math.ceil((p / 100) * sortedDurations.length) - 1),
    );
    return sortedDurations[idx];
  };
  const totalMs = sortedDurations.reduce((sum, value) => sum + value, 0);
  const status503Count = apiTimings.filter((entry) => entry.status === 503).length;
  const slowest = [...apiTimings]
    .sort((a, b) => b.durationMs - a.durationMs)
    .slice(0, 10);
  return {
    count: apiTimings.length,
    status503Count,
    totalMs,
    p50Ms: percentile(50),
    p95Ms: percentile(95),
    maxMs: sortedDurations[sortedDurations.length - 1],
    slowest,
  };
}

function printApiTimingSummary(stream = process.stdout) {
  const summary = summarizeApiTimings();
  stream.write(
    `API /api/v1/* summary: count=${summary.count} 503s=${summary.status503Count} total=${summary.totalMs}ms p50=${summary.p50Ms}ms p95=${summary.p95Ms}ms max=${summary.maxMs}ms\n`,
  );
  for (const entry of summary.slowest) {
    stream.write(
      `  slow-api: ${entry.durationMs}ms ${entry.status} ${entry.method} ${entry.path} (step=${entry.step}${entry.subStep ? `/${entry.subStep}` : ''})\n`,
    );
  }
  return summary;
}

function stopBackend({ removePidFile = false } = {}) {
  const rmClause = removePidFile ? ` rm -f '${pidFile}';` : '';
  wsl(
    `if [ -f '${pidFile}' ]; then pid=$(cat '${pidFile}'); kill -TERM "$pid" 2>/dev/null || true; for _ in $(seq 1 50); do kill -0 "$pid" 2>/dev/null || break; sleep 0.1; done; if kill -0 "$pid" 2>/dev/null; then kill -KILL "$pid" 2>/dev/null || true; fi;${rmClause} fi`,
  );
}

async function teardown({ removeServeLog = true } = {}) {
  if (teardownPromise) return teardownPromise;
  teardownPromise = (async () => {
    if (browser) {
      await Promise.race([browser.close().catch(() => {}), sleep(3000)]);
      browser = null;
    }
    stopBackend({ removePidFile: true });
    for (const { child } of children) {
      if (child.exitCode !== null || child.pid === undefined) continue;
      if (process.platform === 'win32') {
        spawnSync('taskkill', ['/PID', String(child.pid), '/T', '/F'], { stdio: 'ignore' });
      } else {
        child.kill('SIGKILL');
      }
    }
    await sleep(1000);
    if (process.platform === 'win32' && ownsPorts) {
      // The shell child can exit while its grandchild keeps the port. Own the
      // port, not the process tree.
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
    if (DATA_ROOT_MODE === 'wsl-tmp') {
      wsl(`rm -rf '${wslRoot}'`);
    } else if (tempRoot) {
      try {
        rmSync(tempRoot, { recursive: true, force: true });
      } catch {
        // A still-held file leaves the temp root for the OS to clean.
      }
    }
    if (removeServeLog) {
      wsl(`rm -f '${serveLogFile}'`);
    }
  })();
  return teardownPromise;
}

// Hard 8-minute watchdog: logs active step/sub-step + backend log tail,
// runs full teardown so Chrome/Vite/WSL/temp dirs never leak, then exits 3.
const watchdog = setTimeout(() => {
  void (async () => {
    const elapsedMs = Date.now() - runStartedAt;
    process.stderr.write(
      `E2E FAIL watchdog timeout at step=${currentStep} subStep=${currentSubStep || 'none'} elapsed=${elapsedMs}ms dataRootMode=${DATA_ROOT_MODE}\n`,
    );
    printApiTimingSummary(process.stderr);
    const logTail = wsl(`tail -n 60 '${serveLogFile}' 2>/dev/null || true`);
    if (logTail.stdout && logTail.stdout.trim()) {
      process.stderr.write(
        `--- tail ${serveLogFile} ---\n${logTail.stdout}\n--- end tail ---\n`,
      );
    }
    const hardExit = setTimeout(() => process.exit(3), 15000);
    hardExit.unref();
    await teardown({ removeServeLog: false });
    process.exit(3);
  })();
}, 8 * 60 * 1000);

function start(name, command, args, options = {}) {
  const child = spawn(command, args, {
    stdio: ['ignore', 'pipe', 'pipe'],
    ...options,
  });
  child.stdout.on('data', () => {});
  child.stderr.on('data', () => {});
  child.on('exit', () => {
    exits += 1;
  });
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

function startBackend(dataRoot = wslRoot) {
  const aiBaseUrl = process.env.AI_BASE_URL ?? '';
  const aiToken = process.env.AI_INTERNAL_TOKEN ?? '';
  const aiEnv = aiBaseUrl ? `AI_BASE_URL='${aiBaseUrl}' AI_INTERNAL_TOKEN='${aiToken}' ` : '';
  const script = `${aiEnv}'${BIN}' serve --data-root '${dataRoot}' --bind 127.0.0.1:${BACKEND_PORT} --origin ${ORIGIN} >'${serveLogFile}' 2>&1 & child=$!; echo $child > '${pidFile}'; wait $child`;
  return start('backend', 'wsl.exe', [
    '-d',
    'Ubuntu-24.04',
    '--exec',
    'bash',
    '-lc',
    script,
  ]);
}

async function waitFor(label, check, timeoutMs = 60000) {
  const deadline = Date.now() + timeoutMs;
  for (;;) {
    try {
      if (await check()) return;
    } catch {
      // Keep polling until the deadline.
    }
    if (Date.now() >= deadline) throw new Error(`timed out waiting for ${label}`);
    await sleep(250);
  }
}

async function reachable(url) {
  const response = await fetch(url);
  return response.ok;
}

/** The process that owns the backend port right now, or null when none does. */
function backendListener() {
  const found = wsl(
    `ss -ltnpH 'sport = :${BACKEND_PORT}' | grep -o 'pid=[0-9]*' | head -n 1 | cut -d= -f2`,
  );
  if (found.status !== 0) throw new Error(`listener check failed: ${found.stderr}`);
  const pid = found.stdout.trim();
  if (!pid) return null;
  const recorded = wsl(`cat '${pidFile}'`).stdout.trim();
  if (pid !== recorded) throw new Error(`port owned by ${pid}, not by ${recorded}`);
  const details = wsl(`ps -o lstart= -p ${pid}; tr '\\0' ' ' < /proc/${pid}/cmdline`);
  const [startedAt, command] = details.stdout.trim().split('\n');
  return { pid, startedAt: startedAt.trim(), command: command.trim() };
}

const results = [];
let stepIndex = 0;
let pageHandle = null;

async function step(page, name, action) {
  stepIndex += 1;
  const label = `${String(stepIndex).padStart(2, '0')}-${name}`;
  currentStep = label;
  currentSubStep = 'action';
  const stepStart = Date.now();
  process.stdout.write(`STEP ${label} START (+${stepStart - runStartedAt}ms)\n`);
  pageHandle = page;
  await action();
  const actionMs = Date.now() - stepStart;
  currentSubStep = 'screenshot';
  const shotStart = Date.now();
  await page.screenshot({ path: join(EVIDENCE, `${label}.png`), fullPage: true });
  const screenshotMs = Date.now() - shotStart;
  const elapsedMs = Date.now() - stepStart;
  const cumulativeMs = Date.now() - runStartedAt;
  stepTimings.push({ label, elapsedMs, actionMs, screenshotMs, cumulativeMs });
  process.stdout.write(
    `STEP ${label} DONE total=${elapsedMs}ms action=${actionMs}ms screenshot=${screenshotMs}ms cumulative=${cumulativeMs}ms\n`,
  );
  results.push(label);
  currentSubStep = '';
}

async function clickText(page, selector, text, within = null) {
  const scope = within ?? 'body';
  const deadline = Date.now() + 25000;
  for (;;) {
    const handles = await page.$$(`${scope} ${selector}`);
    for (const handle of handles) {
      const content = await handle.evaluate((element) => element.textContent ?? '');
      if (content.includes(text)) {
        await handle.click();
        return;
      }
    }
    if (Date.now() >= deadline) {
      throw new Error(`no ${selector} containing ${JSON.stringify(text)} inside ${scope}`);
    }
    await sleep(200);
  }
}

const MEMORY_LIST = 'section[aria-labelledby="memory-list-title"]';
const WORKSPACE = 'section[aria-label="Memory workspace"]';

/** The memory count shown above the list. */
async function waitListCount(page, count) {
  await page.waitForFunction(
    (list, wanted) =>
      document.querySelector(`${list} [role="status"]`)?.textContent?.trim() === wanted,
    { polling: 100, timeout: 30000 },
    MEMORY_LIST,
    String(count),
  );
}

async function waitView(page, label) {
  await page.waitForFunction(
    (wanted) =>
      document
        .querySelector('[aria-label="Memory view"] button[aria-pressed="true"]')
        ?.textContent?.includes(wanted) === true,
    { polling: 100, timeout: 10000 },
    label,
  );
}

async function showView(page, label) {
  await clickText(page, 'button', label, '[aria-label="Memory view"]');
  await waitView(page, label);
}

/** Opens a memory in the library and reads back what the interface shows. */
async function readPublished(page, title) {
  await clickText(page, 'a', 'Memories');
  await showView(page, 'Library');
  await clickText(page, 'button', title, MEMORY_LIST);
  await clickText(page, 'button', 'Full details', WORKSPACE);
  return page.evaluate((workspace) => {
    const root = document.querySelector(workspace);
    const field = (label) =>
      [...root.querySelectorAll('dt')].find((term) => term.textContent === label)
        ?.nextElementSibling?.textContent ?? null;
    return {
      title: root.querySelector('h2')?.textContent ?? null,
      id: field('Memory id'),
      revision: field('Revision'),
      integrity: field('Integrity'),
      updated: field('Updated'),
      content: root.querySelector('[aria-label="Memory content"]')?.textContent ?? null,
    };
  }, WORKSPACE);
}

/** Opens the header Memories menu (view switch now lives there) if closed. */
async function openMemoriesMenu(page) {
  const expanded = await page.evaluate(() => {
    const trigger = document.querySelector('button[aria-haspopup="menu"]');
    return trigger?.getAttribute('aria-expanded') ?? null;
  });
  if (expanded === 'true') return;
  await page.click('button[aria-label="Memories options"]');
  await page.waitForSelector('[role="menu"]', { timeout: 10000 });
}

async function waitText(page, text, timeout = 30000) {
  await page.waitForFunction(
    (wanted) => document.body.innerText.includes(wanted),
    { polling: 100, timeout },
    text,
  );
}

/** Diagnostic only: typing cost and frame rate, to attribute slow steps. */
const inputTimings = [];
async function frameRate(page) {
  return page.evaluate(
    () =>
      new Promise((resolve) => {
        const start = performance.now();
        let frames = 0;
        const tick = () => {
          frames += 1;
          const elapsed = performance.now() - start;
          if (elapsed >= 1000) {
            resolve({
              fps: Math.round((frames * 10000) / elapsed) / 10,
              canvases: document.querySelectorAll('canvas').length,
            });
          } else requestAnimationFrame(tick);
        };
        requestAnimationFrame(tick);
      }),
  );
}

async function fill(page, selector, value) {
  await page.waitForSelector(selector);
  await page.click(selector);
  await page.keyboard.down('Control');
  await page.keyboard.press('A');
  await page.keyboard.up('Control');
  await page.keyboard.press('Backspace');
  const typeStart = Date.now();
  await page.type(selector, value);
  const typeMs = Date.now() - typeStart;
  inputTimings.push({
    step: currentStep,
    selector,
    chars: value.length,
    typeMs,
    msPerChar: Math.round(typeMs / value.length),
    ...(await frameRate(page)),
  });
}

/** Retries one explicit click when the service answers a transient overload. */
async function clickWithOverloadRetry(page, text, done, args = [], attempts = 3) {
  for (let attempt = 1; attempt <= attempts; attempt += 1) {
    await clickText(page, 'button', text);
    try {
      await page.waitForFunction(done, { polling: 100, timeout: 20000 }, ...args);
      return;
    } catch (error) {
      const body = await page.evaluate(() => document.body.innerText);
      if (!body.includes('temporarily unavailable') || attempt === attempts) throw error;
      await sleep(1500);
    }
  }
}

async function login(page) {
  await page.waitForSelector('input[name=email]', { timeout: 20000 });
  await fill(page, 'input[name=email]', EMAIL);
  await fill(page, 'input[name=password]', PASSWORD);
  await clickText(page, 'button', 'Sign in');
  // The shell sidebar is the authenticated marker for any landing section.
  await page.waitForSelector('#app-sidebar', { timeout: 20000 });
}

async function presentWithRetry(page, action) {
  for (let attempt = 1; attempt <= 3; attempt += 1) {
    await clickText(page, 'button', action === 'approve' ? 'Approve' : 'Reject');
    try {
      await page.waitForSelector('pre', { timeout: 20000 });
      return;
    } catch (error) {
      const body = await page.evaluate(() => document.body.innerText);
      if (!body.includes('temporarily unavailable') || attempt === 3) throw error;
      await sleep(1500);
    }
  }
}

async function approval(page, action, expectedRevision) {
  await waitText(page, 'Review');
  await page.screenshot({ path: join(EVIDENCE, `${String(stepIndex).padStart(2, '0')}-review.png`) });
  await presentWithRetry(page, action);
  await clickWithOverloadRetry(
    page,
    action === 'approve' ? 'Confirm approval' : 'Confirm rejection',
    () => document.body.innerText.includes('Decision committed'),
  );
  if (action === 'approve') {
    await clickWithOverloadRetry(
      page,
      'Publish now',
      (revision) => document.body.innerText.includes(`Published revision ${revision}`),
      [expectedRevision],
    );
  }
  await clickText(page, 'button', 'Close');
  await sleep(300);
}

async function main() {
  process.stdout.write(
    `E2E START bin=${BIN} dataRootMode=${DATA_ROOT_MODE} wslRoot=${wslRoot} backendPort=${BACKEND_PORT} frontendPort=${FRONTEND_PORT}\n`,
  );
  mkdirSync(EVIDENCE, { recursive: true });
  for (const stale of ['failure.png', 'failure.txt']) {
    rmSync(join(EVIDENCE, stale), { force: true });
  }
  if (DATA_ROOT_MODE === 'wsl-tmp') {
    const mk = wsl(`mkdir -p '${wslRoot}'`);
    if (mk.status !== 0) {
      throw new Error(`failed to create WSL temp root ${wslRoot}: ${mk.stderr}`);
    }
  } else {
    mkdirSync(tempRoot, { recursive: true });
  }

  for (const port of [BACKEND_PORT, FRONTEND_PORT]) {
    if (await portInUse(port)) throw new Error(`port ${port} is already in use`);
  }
  ownsPorts = true;

  currentSubStep = 'ma-auth-init';
  const initStart = Date.now();
  const initialized = wsl(
    `printf '%s\\n' '${PASSWORD}' | '${BIN}' init --data-root '${wslRoot}' --full-name 'E2E Operator' --email '${EMAIL}'`,
  );
  if (initialized.status !== 0) {
    throw new Error(`init failed: ${initialized.stderr}`);
  }
  const initMs = Date.now() - initStart;

  currentSubStep = 'backend-start';
  const backendStart = Date.now();
  startBackend();
  await waitFor('backend health', () => reachable(`http://127.0.0.1:${BACKEND_PORT}/health`));
  const backendStartMs = Date.now() - backendStart;

  currentSubStep = 'frontend-start';
  const frontendStart = Date.now();
  start(
    'vite',
    'pnpm',
    [
      'exec',
      'vite',
      '--config',
      'apps/web/vite.config.ts',
      '--host',
      '127.0.0.1',
      '--port',
      String(FRONTEND_PORT),
      '--strictPort',
    ],
    {
      shell: true,
      env: {
        ...process.env,
        MEMORY_ATLAS_STANDALONE: `http://127.0.0.1:${BACKEND_PORT}`,
      },
    },
  );
  await waitFor('frontend', () => reachable(ORIGIN));
  const frontendStartMs = Date.now() - frontendStart;

  currentSubStep = 'browser-launch';
  const browserStart = Date.now();
  browser = await puppeteer.launch({
    executablePath: CHROME,
    headless: true,
    protocolTimeout: 600000,
    // Software rendering is the default and the acceptance mode. The hardware
    // mode exists only to compare against it.
    args: [
      '--no-sandbox',
      ...(HARDWARE_GPU ? [] : ['--disable-gpu', '--enable-unsafe-swiftshader']),
      '--js-flags=--expose-gc',
    ],
  });
  const page = await browser.newPage();
  await page.setViewport({ width: 1440, height: 960 });
  const browserLaunchMs = Date.now() - browserStart;
  process.stdout.write(
    `STARTUP DONE init=${initMs}ms backend=${backendStartMs}ms frontend=${frontendStartMs}ms browser=${browserLaunchMs}ms cumulative=${Date.now() - runStartedAt}ms\n`,
  );

  const consoleErrors = [];
  const pageErrors = [];
  const requestOrigins = new Set();
  const failedResponses = [];
  const pendingApiRequests = new Map();

  page.on('console', (message) => {
    if (message.type() === 'error') consoleErrors.push(message.text());
  });
  page.on('pageerror', (error) => pageErrors.push(error.stack ?? String(error)));
  page.on('response', (response) => {
    if (response.status() >= 400) {
      failedResponses.push({ url: response.url(), status: response.status() });
    }
  });
  page.on('request', (request) => {
    const url = request.url();
    if (!url.startsWith('http')) return;
    try {
      const parsed = new URL(url);
      requestOrigins.add(parsed.origin);
      if (parsed.pathname.startsWith('/api/v1/')) {
        pendingApiRequests.set(request, {
          startedAt: Date.now(),
          method: request.method(),
          path: parsed.pathname + parsed.search,
          step: currentStep,
          subStep: currentSubStep,
        });
      }
    } catch {
      // Ignore unparsable requests.
    }
  });
  const finalizeApiRequest = (request, status) => {
    const meta = pendingApiRequests.get(request);
    if (!meta) return;
    pendingApiRequests.delete(request);
    apiTimings.push({
      method: meta.method,
      path: meta.path,
      status,
      durationMs: Date.now() - meta.startedAt,
      step: meta.step,
      subStep: meta.subStep,
    });
  };
  page.on('requestfinished', (request) => {
    finalizeApiRequest(request, request.response()?.status() ?? 0);
  });
  page.on('requestfailed', (request) => {
    finalizeApiRequest(request, request.response()?.status() ?? -1);
  });

  const renderer = await page.evaluate(() => {
    const gl = document.createElement('canvas').getContext('webgl');
    const info = gl?.getExtension('WEBGL_debug_renderer_info');
    return gl ? gl.getParameter(info ? info.UNMASKED_RENDERER_WEBGL : gl.RENDERER) : null;
  });
  process.stdout.write(`RENDERER hardwareGpu=${HARDWARE_GPU} ${renderer}\n`);

  await step(page, 'login', async () => {
    await page.goto(ORIGIN, { waitUntil: 'domcontentloaded' });
    await page.screenshot({ path: join(EVIDENCE, '00-sign-in.png'), fullPage: true });
    await login(page);
  });

  await step(page, 'repository-onboarding', async () => {
    await waitText(page, 'not provisioned');
    await clickText(page, 'button', 'Create my repository');
    await page.waitForFunction(
      () =>
        document
          .querySelector('[data-testid=repository-status]')
          ?.textContent?.includes('ready'),
      { polling: 100, timeout: 60000 },
    );
  });

  await step(page, 'memories-empty', async () => {
    await clickText(page, 'a', 'Memories');
    await waitText(page, 'New memory');
    await waitText(page, 'No memories yet');
  });

  await step(page, 'create-memory', async () => {
    await clickText(page, 'button', 'New memory');
    await fill(page, 'input[name=title]', 'E2E memory');
    await fill(page, 'textarea[name=summary]', 'Created by the browser E2E');
    await fill(
      page,
      'textarea[name=content]',
      '# E2E body\n\nA uniquekeyword body written by the real browser.',
    );
    await clickText(page, 'button', 'Prepare creation');
  });

  await step(page, 'approve-and-publish', async () => {
    await approval(page, 'approve', 1);
    // Single-node graph state after the first published memory.
    await waitListCount(page, 1);
    // The map hint appears only when the graph has at least one node.
    await waitText(page, 'Drag to rotate');
  });

  await step(page, 'search', async () => {
    await clickText(page, 'a', 'Search');
    process.stdout.write('  search: navigated\n');
    await waitText(page, 'Keyword index');
    process.stdout.write('  search: view ready\n');
    // The derived index is initialized explicitly, never by a hidden write.
    const indexState = () =>
      page.evaluate(
        () =>
          document.querySelector('[data-testid=index-status]')?.textContent ?? '',
      );
    const healthy = (await indexState()).includes('healthy');
    process.stdout.write(`  search: index healthy=${healthy}\n`);
    if (!healthy) {
      await clickText(page, 'button', 'Rebuild index');
      await page.waitForFunction(
        () =>
          document
            .querySelector('[data-testid=index-status]')
            ?.textContent?.includes('healthy') === true,
        { polling: 100, timeout: 30000 },
      );
      process.stdout.write('  search: index rebuilt\n');
    }
    await fill(page, 'input[name=query]', 'uniquekeyword');
    await clickText(page, 'button', 'Search');
    process.stdout.write('  search: submitted\n');
    await waitText(page, 'E2E memory');
  });

  await step(page, 'edit-memory', async () => {
    await clickText(page, 'a', 'Memories');
    await showView(page, 'Library');
    await clickText(page, 'button', 'E2E memory', MEMORY_LIST);
    await waitText(page, 'Revision history');
    await clickText(page, 'button', 'Edit');
    await fill(
      page,
      'textarea[name=content]',
      'Edited body with replacementtoken from the real browser.',
    );
    await clickText(page, 'button', 'Prepare edit');
    await approval(page, 'approve', 2);
  });

  await step(page, 'history', async () => {
    await clickText(page, 'summary', 'Revision history', WORKSPACE);
    await clickText(page, 'button', 'Revision 1');
    await waitText(page, 'uniquekeyword');
  });

  await step(page, 'archive', async () => {
    await clickText(page, 'button', 'Revision 1');
    // Wait until the workspace reflects the published edit before preparing
    // the archive, so its expected integrity is the current head.
    await waitText(page, 'replacementtoken');
    await clickText(page, 'button', 'Archive', 'section[aria-label="Memory workspace"]');
    await approval(page, 'approve', 3);
  });

  await step(page, 'archive-view-and-restore', async () => {
    await clickText(page, 'a', 'Archive');
    await waitText(page, 'Archived in this session');
    await clickText(page, 'button', 'Restore previous revision');
    await approval(page, 'approve', 4);
    await waitText(page, 'Archived in this session');
  });

  await step(page, 'refresh-persistence', async () => {
    await page.reload({ waitUntil: 'domcontentloaded' });
    await waitText(page, 'Memory Atlas');
    if (await page.$('input[name=email]')) {
      await login(page);
    }
    await clickText(page, 'a', 'Memories');
    await waitText(page, 'E2E memory');
  });

  await step(page, 'logout-and-login', async () => {
    await clickText(page, 'button', 'Sign out');
    await waitText(page, 'Sign in');
    await login(page);
  });

  const restart = {};

  await step(page, 'server-restart-persistence', async () => {
    const before = await readPublished(page, 'E2E memory');
    if (before.revision !== '4' || !before.content?.includes('replacementtoken')) {
      throw new Error(`unexpected memory before the restart: ${JSON.stringify(before)}`);
    }
    if (!before.id || !before.integrity) throw new Error('memory identity is not shown');
    const first = backendListener();
    if (!first) throw new Error('no backend owns the port before the stop');

    stopBackend();
    const survivor = wsl(`kill -0 ${first.pid}`).status === 0;
    if (survivor) throw new Error('backend survived the stop');
    if (backendListener()) throw new Error('the backend port is still owned after the stop');
    if (await reachable(`http://127.0.0.1:${BACKEND_PORT}/health`).catch(() => false)) {
      throw new Error('backend still answers after the stop');
    }
    // The browser's own route must be down too, so no other server can answer it.
    const downStatus = (await fetch(`${ORIGIN}/api/v1/memories`)).status;
    if (downStatus < 500) throw new Error(`the app route still answers: ${downStatus}`);

    startBackend();
    await waitFor('backend restart', () =>
      reachable(`http://127.0.0.1:${BACKEND_PORT}/health`),
    );
    const second = backendListener();
    if (!second || second.pid === first.pid) {
      throw new Error(`backend was not replaced: ${first.pid} -> ${second?.pid}`);
    }
    if (second.command !== first.command) {
      throw new Error(`the new server runs differently: ${second.command}`);
    }
    process.stdout.write(
      `  restart: pid ${first.pid} (${first.startedAt}) -> ${second.pid} (${second.startedAt}), app route while down: ${downStatus}\n`,
    );
    await page.reload({ waitUntil: 'domcontentloaded' });
    await sleep(800);
    if (await page.$('input[name=email]')) {
      await login(page);
    }
    const after = await readPublished(page, 'E2E memory');
    if (JSON.stringify(after) !== JSON.stringify(before)) {
      throw new Error(
        `memory changed across the restart: ${JSON.stringify(before)} -> ${JSON.stringify(after)}`,
      );
    }
    process.stdout.write(`  restart: same memory ${after.id} revision ${after.revision}\n`);
    Object.assign(restart, { first, second, downStatus, before, after });
  });

  await step(page, 'reject-flow', async () => {
    await clickText(page, 'button', 'New memory');
    await fill(page, 'input[name=title]', 'Rejected memory');
    await fill(page, 'textarea[name=summary]', 'Will be rejected');
    await fill(page, 'textarea[name=content]', 'Never published.');
    await clickText(page, 'button', 'Prepare creation');
    await waitText(page, 'Review');
    await clickText(page, 'button', 'Reject');
    await page.waitForSelector('pre', { timeout: 20000 });
    await clickText(page, 'button', 'Confirm rejection');
    await waitText(page, 'Decision committed');
    await clickText(page, 'button', 'Close');
  });

  const visualization = {};

  await step(page, 'visualization-and-scale', async () => {
    const step15Timings = {};

    // A synthetic but real corpus, created through the same authorized API
    // from inside the browser, so the real cookies and CSRF rules apply.
    currentSubStep = 'seed-corpus';
    const seedStart = Date.now();
    const seeded = await page.evaluate(async (count) => {
      const readCookie = (name) => {
        for (const entry of document.cookie.split(';')) {
          const pair = entry.trim();
          const separator = pair.indexOf('=');
          if (separator !== -1 && pair.slice(0, separator) === name) {
            return decodeURIComponent(pair.slice(separator + 1));
          }
        }
        return null;
      };
      const csrf = readCookie('ma_csrf');
      if (!csrf) throw new Error('csrf cookie missing');
      let retry503Count = 0;
      let totalCalls = 0;
      const call = async (method, path, body, extra = {}, attempts = 5) => {
        const headers = { 'x-csrf-token': csrf, origin: location.origin, ...extra };
        if (body !== undefined) headers['content-type'] = 'application/json';
        for (let attempt = 1; ; attempt += 1) {
          totalCalls += 1;
          const response = await fetch(path, {
            method,
            headers,
            body: body === undefined ? undefined : JSON.stringify(body),
            credentials: 'same-origin',
          });
          if (response.ok) {
            return response.status === 204 ? null : response.json();
          }
          const text = await response.text();
          if (response.status === 503 && attempt < attempts) {
            retry503Count += 1;
            await new Promise((resolve) => setTimeout(resolve, 250 * attempt));
            continue;
          }
          throw new Error(`${method} ${path} -> ${response.status} ${text}`);
        }
      };
      const create = async (index, relationships) => {
        // The non-idempotent create is never retried on overload.
        const proposal = await call(
          'POST',
          '/api/v1/memories',
          {
            draft: {
              title: `Synthetic ${index}`,
              summary: 'synthetic summary',
              content: `Synthetic body ${index} with scaletoken.`,
              knowledgeType: 'lesson',
              importance: 'medium',
              tags: ['synthetic'],
              relationships,
            },
          },
          {},
          1,
        );
        await call('POST', `/api/v1/proposals/${proposal.token}/present`, {
          action: 'approve',
        });
        await call(
          'POST',
          `/api/v1/proposals/${proposal.token}/decide`,
          { decision: 'approve' },
          { 'idempotency-key': `scale-${index}` },
        );
        await call('POST', `/api/v1/proposals/${proposal.token}/publish`);
        // Let the invalidation refetches settle before the next seed.
        await new Promise((resolve) => setTimeout(resolve, 250));
      };
      const anchor = (await call('GET', '/api/v1/memories?limit=1')).items[0].id;
      const half = count / 2;
      // First half stays disconnected.
      const firstHalfStart = performance.now();
      for (let index = 0; index < half; index += 1) await create(index, []);
      const seedFirstHalfMs = Math.round(performance.now() - firstHalfStart);

      const graphDiscStart = performance.now();
      const disconnected = (await call('GET', '/api/v1/graph')).relationships.length;
      const graphDisconnectedMs = Math.round(performance.now() - graphDiscStart);

      // Second half references the anchor, so edges are real.
      const secondHalfStart = performance.now();
      for (let index = half; index < count; index += 1) {
        await create(index, [{ targetMemoryId: anchor, kind: 'references' }]);
      }
      const seedSecondHalfMs = Math.round(performance.now() - secondHalfStart);

      const graphConnStart = performance.now();
      const connected = (await call('GET', '/api/v1/graph')).relationships.length;
      const graphConnectedMs = Math.round(performance.now() - graphConnStart);

      return {
        seeded: count,
        disconnected,
        connected,
        seedFirstHalfMs,
        seedSecondHalfMs,
        graphDisconnectedMs,
        graphConnectedMs,
        retry503Count,
        totalCalls,
      };
    }, 40);
    step15Timings.seedTotalMs = Date.now() - seedStart;
    step15Timings.seedFirstHalfMs = seeded.seedFirstHalfMs;
    step15Timings.seedSecondHalfMs = seeded.seedSecondHalfMs;
    step15Timings.graphDisconnectedMs = seeded.graphDisconnectedMs;
    step15Timings.graphConnectedMs = seeded.graphConnectedMs;
    step15Timings.retry503Count = seeded.retry503Count;
    step15Timings.seedApiCalls = seeded.totalCalls;
    process.stdout.write(
      `  step15 seed: total=${step15Timings.seedTotalMs}ms seed(0..20)=${seeded.seedFirstHalfMs}ms seed(20..40)=${seeded.seedSecondHalfMs}ms graphDisc=${seeded.graphDisconnectedMs}ms graphConn=${seeded.graphConnectedMs}ms 503retries=${seeded.retry503Count} calls=${seeded.totalCalls} disconnected_edges=${seeded.disconnected} connected_edges=${seeded.connected}\n`,
    );
    if (seeded.disconnected !== 0 || seeded.connected !== seeded.seeded / 2) {
      throw new Error(
        `unexpected edge counts ${seeded.disconnected}/${seeded.connected}`,
      );
    }

    currentSubStep = 'gc-before';
    const gcBeforeStart = Date.now();
    await page.evaluate(() => {
      window.gc?.();
    });
    await sleep(300);
    const heapBefore = (await page.metrics()).JSHeapUsedSize;
    step15Timings.gcBeforeMs = Date.now() - gcBeforeStart;

    await clickText(page, 'a', 'Memories');
    await showView(page, '3D view');

    currentSubStep = 'page-reload';
    const started = Date.now();
    // An explicit reload, because the hash is already #/memories and a
    // same-document navigation would keep the stale query cache.
    await page.reload({ waitUntil: 'domcontentloaded' });
    step15Timings.reloadMs = Date.now() - started;

    currentSubStep = 'canvas-wait';
    const canvasWaitStart = Date.now();
    await page.waitForSelector('canvas', { timeout: 30000 });
    step15Timings.canvasWaitMs = Date.now() - canvasWaitStart;
    const canvasMs = Date.now() - started;

    currentSubStep = 'counts-wait';
    const countsWaitStart = Date.now();
    await waitListCount(page, 41);
    step15Timings.countsWaitMs = Date.now() - countsWaitStart;
    process.stdout.write(
      `  step15 load: gcBefore=${step15Timings.gcBeforeMs}ms reload=${step15Timings.reloadMs}ms canvasWait=${step15Timings.canvasWaitMs}ms countsWait=${step15Timings.countsWaitMs}ms\n`,
    );

    // List view remains available for accessibility and no-WebGL devices.
    currentSubStep = 'list-to-neural';
    const listStart = Date.now();
    await openMemoriesMenu(page);
    await clickText(page, 'button', 'List view');
    await waitView(page, 'Library');
    await waitText(page, 'Choose a memory from the library.');
    step15Timings.listViewMs = Date.now() - listStart;
    const neuralStart = Date.now();
    await openMemoriesMenu(page);
    await clickText(page, 'button', 'Neural map');
    await waitView(page, '3D view');
    await page.waitForSelector('canvas', { visible: true });
    step15Timings.neuralMapMs = Date.now() - neuralStart;
    step15Timings.listToNeuralMs = Date.now() - listStart;

    // Ctrl+K focuses the top search.
    currentSubStep = 'ctrl-k';
    const ctrlKStart = Date.now();
    await page.keyboard.down('Control');
    await page.keyboard.press('KeyK');
    await page.keyboard.up('Control');
    const focused = await page.evaluate(() => document.activeElement?.tagName ?? '');
    if (focused !== 'INPUT') throw new Error(`Ctrl+K did not focus search, got ${focused}`);
    await page.keyboard.type('scaletoken');
    const firstResult = async () => {
      await page.waitForFunction(
        () =>
          [...document.querySelectorAll('#memory-search-results [role="option"]')].some(
            (option) => option.textContent?.includes('Synthetic 0'),
          ),
        { polling: 100, timeout: 30000 },
      );
    };
    await firstResult();
    step15Timings.ctrlKMs = Date.now() - ctrlKStart;

    // Camera controls run against the real canvas.
    currentSubStep = 'camera-controls';
    const cameraStart = Date.now();
    for (const label of ['Reset view', 'Fit brain']) {
      await page.click(`button[aria-label="${label}"]`);
      await sleep(250);
    }
    await page.keyboard.down('Control');
    await page.keyboard.press('KeyK');
    await page.keyboard.up('Control');
    await firstResult();
    await clickText(page, '[role="option"]', 'Synthetic 0', '#memory-search-results');
    await page.waitForFunction(
      (workspace) => {
        const text = document.querySelector(workspace)?.textContent ?? '';
        return text.includes('Synthetic 0') && text.includes('synthetic summary');
      },
      { polling: 100, timeout: 30000 },
      WORKSPACE,
    );
    await page.click('button[aria-label="Focus selection"]');
    await sleep(250);
    step15Timings.cameraControlsMs = Date.now() - cameraStart;

    process.stdout.write(
      `  step15 interact: listToNeural=${step15Timings.listToNeuralMs}ms (list=${step15Timings.listViewMs}ms neural=${step15Timings.neuralMapMs}ms) ctrlK=${step15Timings.ctrlKMs}ms camera=${step15Timings.cameraControlsMs}ms\n`,
    );

    // Repeated navigation must not accumulate canvases.
    const navCycles = [];
    for (let round = 0; round < 3; round += 1) {
      currentSubStep = `nav-cycle-${round + 1}`;
      const cycleStart = Date.now();
      await clickText(page, 'a', 'Search');
      await waitText(page, 'Keyword index');
      const searchMs = Date.now() - cycleStart;
      const memoriesStart = Date.now();
      await clickText(page, 'a', 'Memories');
      await page.waitForSelector('canvas');
      const memoriesMs = Date.now() - memoriesStart;
      const totalMs = Date.now() - cycleStart;
      navCycles.push({ round: round + 1, searchMs, memoriesMs, totalMs });
      process.stdout.write(
        `  step15 nav-cycle-${round + 1}: total=${totalMs}ms toSearch=${searchMs}ms toMemories=${memoriesMs}ms\n`,
      );
    }
    step15Timings.navCycles = navCycles;

    const canvases = await page.$$eval('canvas', (elements) => elements.length);
    currentSubStep = 'gc-after';
    const gcAfterStart = Date.now();
    await sleep(500);
    await page.evaluate(() => {
      window.gc?.();
    });
    await sleep(300);
    const heapAfter = (await page.metrics()).JSHeapUsedSize;
    step15Timings.gcAfterMs = Date.now() - gcAfterStart;

    if (canvases !== 1) throw new Error(`expected one canvas, found ${canvases}`);

    // Mobile screenshot for owner review, then restore the desktop viewport.
    currentSubStep = 'mobile-screenshot';
    const mobileStart = Date.now();
    await page.setViewport({ width: 480, height: 900 });
    await sleep(600);
    // The redesign shows the graph totals only in the narrow layout's legend.
    await waitText(page, '41 memories · 20 connections');
    await page.screenshot({
      path: join(EVIDENCE, '15-mobile-memories.png'),
      fullPage: true,
    });
    await page.setViewport({ width: 1440, height: 960 });
    await sleep(400);
    step15Timings.mobileScreenshotMs = Date.now() - mobileStart;
    process.stdout.write(
      `  step15 wrap: gcAfter=${step15Timings.gcAfterMs}ms mobileScreenshot=${step15Timings.mobileScreenshotMs}ms canvases=${canvases}\n`,
    );

    Object.assign(visualization, {
      canvasMs,
      canvasesAfterNavigation: canvases,
      heapBefore,
      heapAfter,
      nodes: 41,
      timings: step15Timings,
    });
  });

  currentStep = 'verify-evidence';
  currentSubStep = '';
  const apiTimingSummary = printApiTimingSummary(process.stdout);

  const unexpectedConsole = consoleErrors.filter(
    (message) =>
      !message.includes('WebGL') &&
      !message.includes('THREE.WebGLRenderer') &&
      // Failed resources are classified precisely below by URL and status.
      !message.startsWith('Failed to load resource'),
  );
  const unexpectedResponses = failedResponses.filter(({ url, status }) => {
    if (url.endsWith('/favicon.ico') && status === 404) return false;
    if (status === 401 && url.includes('/api/auth/me')) return false;
    // A memory that just left the active set is expected to read as 404.
    if (status === 404 && /\/api\/v1\/memories\/[^/]+$/.test(url)) return false;
    // A bounded admission rejection the app retries and the flow recovers from.
    if (status === 503 && url.includes('/api/v1/')) return false;
    return true;
  });
  const foreignOrigins = [...requestOrigins].filter((origin) => origin !== ORIGIN);

  const evidence = {
    date: new Date().toISOString(),
    origin: ORIGIN,
    backend: `http://127.0.0.1:${BACKEND_PORT}`,
    dataRootMode: DATA_ROOT_MODE,
    dataRoot: wslRoot,
    totalElapsedMs: Date.now() - runStartedAt,
    startupTimings: {
      initMs,
      backendStartMs,
      frontendStartMs,
      browserLaunchMs,
    },
    steps: results,
    stepTimings,
    renderer,
    hardwareGpu: HARDWARE_GPU,
    inputTimings,
    restart,
    visualization,
    apiTimingSummary,
    consoleErrors,
    unexpectedConsole,
    pageErrors,
    failedResponses,
    unexpectedResponses,
    requestOrigins: [...requestOrigins],
    foreignOrigins,
  };
  writeFileSync(join(EVIDENCE, 'e2e-evidence.json'), JSON.stringify(evidence, null, 2));

  if (pageErrors.length > 0) throw new Error(`page errors: ${pageErrors.join('; ')}`);
  if (unexpectedConsole.length > 0) {
    throw new Error(`console errors: ${unexpectedConsole.join('; ')}`);
  }
  if (unexpectedResponses.length > 0) {
    throw new Error(
      `unexpected failed responses: ${unexpectedResponses
        .map(({ url, status }) => `${status} ${url}`)
        .join(', ')}`,
    );
  }
  if (foreignOrigins.length > 0) {
    throw new Error(`requests left the standalone origin: ${foreignOrigins.join(', ')}`);
  }
  process.stdout.write(
    `E2E PASS ${results.length} steps total=${Date.now() - runStartedAt}ms dataRootMode=${DATA_ROOT_MODE}\n`,
  );
}

try {
  await main();
} catch (error) {
  if (pageHandle) {
    await pageHandle
      .screenshot({ path: join(EVIDENCE, 'failure.png'), fullPage: true })
      .catch(() => {});
    const text = await pageHandle
      .evaluate(() => document.body.innerText.slice(0, 6000))
      .catch(() => '');
    writeFileSync(join(EVIDENCE, 'failure.txt'), text);
  }
  printApiTimingSummary(process.stderr);
  process.stderr.write(
    `E2E FAIL step=${currentStep} subStep=${currentSubStep || 'none'} ${error instanceof Error ? error.message : String(error)}\n`,
  );
  process.exitCode = 1;
} finally {
  clearTimeout(watchdog);
  await teardown({ removeServeLog: process.exitCode !== 1 });
  // Children may hold inherited handles; the run is over either way.
  setTimeout(() => process.exit(process.exitCode ?? 0), 200).unref();
}
