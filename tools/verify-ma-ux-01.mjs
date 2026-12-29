#!/usr/bin/env node
/**
 * Isolated real-browser verification harness for MA-UX-01.
 *
 * Serves deterministic synthetic fixtures on a loopback port and launches the
 * real Vite web app in Chrome via puppeteer-core. Never touches production
 * databases, real credentials, or user memories.
 *
 * Usage:
 *   node tools/verify-ma-ux-01.mjs --phase before
 *   node tools/verify-ma-ux-01.mjs --phase after
 */
import http from 'node:http';
import { spawn, spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import puppeteer from 'puppeteer-core';

const ROOT = resolve(process.cwd());
const args = process.argv.slice(2);
const phaseIdx = args.indexOf('--phase');
const PHASE = phaseIdx >= 0 && args[phaseIdx + 1] ? args[phaseIdx + 1] : 'after';
if (PHASE !== 'before' && PHASE !== 'after' && PHASE !== 'focused') {
  console.error('Usage: node tools/verify-ma-ux-01.mjs --phase before|after|focused');
  process.exit(2);
}

const EVIDENCE_DIR = join(ROOT, 'docs', 'implementation', 'ma-ux-01-evidence', PHASE);
const SCREENSHOTS_DIR = join(EVIDENCE_DIR, 'screenshots');
mkdirSync(SCREENSHOTS_DIR, { recursive: true });

const API_PORT = 9145;
const WEB_PORT = 9144;
const ORIGIN = `http://127.0.0.1:${WEB_PORT}`;

const CHROME_CANDIDATES = [
  process.env.CHROME_PATH,
  'C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe',
  'C:\\Program Files (x86)\\Google\\Chrome\\Application\\chrome.exe',
  'C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe',
  'C:\\Program Files\\Microsoft\\Edge\\Application\\msedge.exe',
].filter(Boolean);

const CHROME = CHROME_CANDIDATES.find((candidate) => existsSync(candidate));
if (!CHROME) {
  console.error('No Chrome or Edge executable found.');
  process.exit(2);
}

const PAGES = [
  { id: 'overview', title: 'Overview' },
  { id: 'memories', title: 'Memories' },
  { id: 'proposals', title: 'Proposals' },
  { id: 'search', title: 'Search' },
  { id: 'projects', title: 'Projects' },
  { id: 'archive', title: 'Archive' },
  { id: 'account', title: 'Account' },
  { id: 'sessions', title: 'Sessions' },
];

const VIEWPORTS = [
  { name: '1920x1080', width: 1920, height: 1080 },
  { name: '1536x864', width: 1536, height: 864 },
  { name: '1366x768', width: 1366, height: 768 },
  { name: '1280x720', width: 1280, height: 720 },
  { name: '1024x768', width: 1024, height: 768 },
  { name: '390x844', width: 390, height: 844 },
];

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

// Synthetic fixtures (strictly isolated, zero real data)
let fixtureMode = 'populated'; // 'populated' | 'empty'

const PRINCIPAL = {
  session_id: 'session-ux01-synthetic-0001',
  principal_id: 'principal-ux01-synthetic-0001',
  audience: 'memory-atlas',
  request_id: 'req-ux01-1',
};

const POPULATED_MEMORIES = [
  {
    id: 'mem-ux01-1',
    title: 'Markdown canonical storage invariant',
    summary: 'Approved memories persist as Markdown files with derived indexes.',
    content: '# Markdown canonical storage\n\nAll durable memories live as verified Markdown files.',
    knowledgeType: 'decision',
    importance: 'high',
    confidence: 0.96,
    tags: ['storage', 'architecture'],
    featureIds: ['MA-UX-01'],
    scope: 'project',
    projectId: 'atlas-core',
    lifecycle: 'active',
    revision: 2,
    createdAt: '2026-12-20T10:00:00Z',
    updatedAt: '2026-12-27T11:30:00Z',
    origin: 'human',
    integrity: 'sha256:synthetic-1',
    relationships: [
      { targetMemoryId: 'mem-ux01-2', kind: 'supports', note: 'Index rebuilds from canonical files' },
    ],
  },
  {
    id: 'mem-ux01-2',
    title: 'Human approval gate for AI proposals',
    summary: 'Assistants can only submit pending drafts; owners approve publication.',
    content: '# Approval gate\n\nEvery AI-generated draft waits in the Proposals inbox.',
    knowledgeType: 'constraint',
    importance: 'critical',
    confidence: 0.99,
    tags: ['governance', 'proposals'],
    featureIds: ['MA-DAILY-03'],
    scope: 'workspace',
    projectId: null,
    lifecycle: 'active',
    revision: 1,
    createdAt: '2026-12-21T09:15:00Z',
    updatedAt: '2026-12-21T09:15:00Z',
    origin: 'human',
    integrity: 'sha256:synthetic-2',
    relationships: [],
  },
  {
    id: 'mem-ux01-3',
    title: 'Project workspace isolation policy',
    summary: 'Bind each workspace path to one stable project identifier.',
    content: '# Project isolation\n\nExplicit bindings avoid accidental cross-project context leaks.',
    knowledgeType: 'convention',
    importance: 'medium',
    confidence: 0.91,
    tags: ['projects', 'isolation'],
    featureIds: ['MA-DAILY-05'],
    scope: 'project',
    projectId: 'atlas-core',
    lifecycle: 'active',
    revision: 1,
    createdAt: '2026-12-22T14:20:00Z',
    updatedAt: '2026-12-22T14:20:00Z',
    origin: 'human',
    integrity: 'sha256:synthetic-3',
    relationships: [],
  },
];

const POPULATED_PROPOSALS = {
  pendingCount: 2,
  items: [
    {
      token: 'prop-ux01-1',
      integrationId: 'int-synthetic-grok',
      sourcePlatform: 'grok-build',
      status: 'pending',
      projectId: 'atlas-core',
      title: 'Progressive disclosure for page guidance',
      summary: 'Move repeated page descriptions into a contextual popover beside the title.',
      content: 'Use one reusable info button beside the shared header title.',
      knowledgeType: 'decision',
      importance: 'medium',
      tags: ['ux', 'accessibility'],
      createdAt: '2026-12-28T08:00:00Z',
    },
    {
      token: 'prop-ux01-2',
      integrationId: 'int-synthetic-opencode',
      sourcePlatform: 'opencode',
      status: 'pending',
      projectId: null,
      title: 'Viewport-safe popover positioning',
      summary: 'Clamp contextual popovers to viewport bounds on narrow screens.',
      content: 'Always flip or shift popovers so no text clips off screen.',
      knowledgeType: 'pattern',
      importance: 'medium',
      tags: ['ux', 'responsive'],
      createdAt: '2026-12-28T09:00:00Z',
    },
  ],
};

const POPULATED_PROJECTS = {
  items: [
    {
      projectId: 'atlas-core',
      displayName: 'Memory Atlas Core',
      description: 'Core workspace for Memory Atlas architecture and UX decisions.',
      sharedScope: false,
      workspacePaths: ['c:/synthetic/memory-atlas'],
      memoryCount: 2,
      registered: true,
      createdAt: '2026-12-18T10:00:00Z',
      updatedAt: '2026-12-27T10:00:00Z',
    },
    {
      projectId: 'legacy-notes',
      displayName: 'legacy-notes',
      description: '',
      sharedScope: false,
      workspacePaths: [],
      memoryCount: 1,
      registered: false,
      createdAt: null,
      updatedAt: null,
    },
  ],
};

const POPULATED_SESSIONS = [
  {
    session_id: PRINCIPAL.session_id,
    created_at: '2026-12-28T08:00:00Z',
    last_used_at: '2026-12-28T11:00:00Z',
    expires_at: '2027-01-04T08:00:00Z',
    idle_expires_at: '2026-12-28T13:00:00Z',
  },
  {
    session_id: 'session-ux01-synthetic-0002',
    created_at: '2026-12-27T16:00:00Z',
    last_used_at: '2026-12-28T09:30:00Z',
    expires_at: '2027-01-03T16:00:00Z',
    idle_expires_at: '2026-12-28T12:30:00Z',
  },
];

function createStubServer() {
  return http.createServer((req, res) => {
    const url = new URL(req.url ?? '/', `http://127.0.0.1:${API_PORT}`);
    const pathname = url.pathname;
    const send = (status, body) => {
      res.writeHead(status, { 'content-type': 'application/json' });
      res.end(JSON.stringify(body));
    };

    if (pathname === '/__health') return send(200, { ok: true });
    if (pathname === '/__mode' && req.method === 'POST') {
      const m = url.searchParams.get('mode');
      if (m === 'empty' || m === 'populated') fixtureMode = m;
      return send(200, { mode: fixtureMode });
    }

    if (pathname === '/api/auth/me') return send(200, PRINCIPAL);
    if (pathname === '/api/auth/sessions') {
      return send(200, fixtureMode === 'empty' ? [POPULATED_SESSIONS[0]] : POPULATED_SESSIONS);
    }

    if (pathname === '/api/v1/repository') {
      return send(200, { status: 'ready' });
    }
    if (pathname === '/api/v1/memories' && req.method === 'GET') {
      return send(200, {
        items: fixtureMode === 'empty' ? [] : POPULATED_MEMORIES,
        nextCursor: null,
      });
    }
    if (pathname.startsWith('/api/v1/memories/') && req.method === 'GET') {
      const id = decodeURIComponent(pathname.split('/')[4] ?? '');
      const found = POPULATED_MEMORIES.find((m) => m.id === id) ?? POPULATED_MEMORIES[0];
      return send(200, found);
    }
    if (pathname === '/api/v1/memories/search' && req.method === 'POST') {
      const items = fixtureMode === 'empty' ? [] : POPULATED_MEMORIES;
      return send(200, {
        results: items.map((m) => ({
          memory: m,
          snippet: m.summary,
          source: 'keyword',
        })),
        mode: 'keyword',
        semanticAvailable: true,
        degraded: false,
      });
    }
    if (pathname === '/api/v1/graph') {
      return send(200, {
        memories: fixtureMode === 'empty' ? [] : POPULATED_MEMORIES,
        relationships:
          fixtureMode === 'empty'
            ? []
            : [
                {
                  sourceMemoryId: 'mem-ux01-1',
                  targetMemoryId: 'mem-ux01-2',
                  kind: 'supports',
                  origin: 'confirmed',
                },
                {
                  sourceMemoryId: 'mem-ux01-1',
                  targetMemoryId: 'mem-ux01-3',
                  kind: 'related',
                  origin: 'inferred',
                  confidence: 0.84,
                  explanation: 'Both memories reference project workspace boundaries.',
                },
              ],
        truncated: false,
        meta: {
          confirmedCount: fixtureMode === 'empty' ? 0 : 1,
          inferredCount: fixtureMode === 'empty' ? 0 : 1,
          semanticEmbeddingsUsed: true,
          bounded: false,
        },
      });
    }
    if (pathname === '/api/v1/index') {
      return send(200, {
        installed: true,
        formatVersion: 2,
        documents: fixtureMode === 'empty' ? 0 : 3,
        indexed: fixtureMode === 'empty' ? 0 : 3,
        removed: 0,
        stale: 0,
        invalid: 0,
        integrity: true,
        readiness: 'ready',
        semanticAvailable: true,
      });
    }
    if (pathname === '/api/v1/agent-proposals') {
      return send(
        200,
        fixtureMode === 'empty' ? { pendingCount: 0, items: [] } : POPULATED_PROPOSALS,
      );
    }
    if (pathname === '/api/v1/projects') {
      return send(200, fixtureMode === 'empty' ? { items: [] } : POPULATED_PROJECTS);
    }

    return send(404, { error: 'not_found', path: pathname });
  });
}

async function waitFor(label, check, timeoutMs = 45000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    try {
      if (await check()) return;
    } catch {
      // retry
    }
    await sleep(250);
  }
  throw new Error(`Timed out waiting for ${label}`);
}

async function measurePageLayout(page) {
  return page.evaluate(() => {
    const header = document.querySelector('header');
    const h1 = header?.querySelector('h1');
    const main = document.querySelector('#main-content');
    const headerRect = header?.getBoundingClientRect();
    const h1Rect = h1?.getBoundingClientRect();
    const mainRect = main?.getBoundingClientRect();
    const firstPanel = main?.querySelector('section, form, canvas, [class*="view"]');
    const firstSection = main?.querySelector('section, form');
    const firstSectionRect = firstSection?.getBoundingClientRect();
    const viewHeaders = main ? Array.from(main.querySelectorAll('header')) : [];
    const headings = Array.from(document.querySelectorAll('h1, h2, h3')).map((el) => ({
      tag: el.tagName,
      text: (el.textContent ?? '').trim(),
    }));
    const h1Text = (h1?.textContent ?? '').trim().toLowerCase();
    const duplicateH2 = headings.filter(
      (h) => h.tag === 'H2' && h.text.toLowerCase() === h1Text,
    );
    const horizontalOverflow =
      document.documentElement.scrollWidth > document.documentElement.clientWidth + 1;
    const bodyOverflowY = getComputedStyle(document.body).overflowY;
    const appRoot = document.querySelector('#root > div');
    const appOverflow = appRoot ? getComputedStyle(appRoot).overflow : '';
    const canvas = document.querySelector('canvas');
    const canvasRect = canvas?.getBoundingClientRect();
    const infoButton = header?.querySelector('button[aria-haspopup="dialog"]');
    const infoRect = infoButton?.getBoundingClientRect();
    const topbarControls = header?.lastElementChild?.getBoundingClientRect();
    const infoCollidesWithControls =
      infoRect && topbarControls
        ? infoRect.right > topbarControls.left + 1
        : false;
    const infoWrapped =
      infoRect && h1Rect
        ? Math.abs((infoRect.top + infoRect.height / 2) - (h1Rect.top + h1Rect.height / 2)) > 14
        : false;

    return {
      headerHeight: headerRect ? Math.round(headerRect.height) : null,
      h1Text: (h1?.textContent ?? '').trim(),
      mainTop: mainRect ? Math.round(mainRect.top) : null,
      firstSectionTop: firstSectionRect ? Math.round(firstSectionRect.top) : null,
      firstContentTop: firstPanel ? Math.round(firstPanel.getBoundingClientRect().top) : null,
      viewHeaderCount: viewHeaders.length,
      duplicateH2Count: duplicateH2.length,
      headings,
      horizontalOverflow,
      scrollWidth: document.documentElement.scrollWidth,
      clientWidth: document.documentElement.clientWidth,
      bodyOverflowY,
      appOverflow,
      hasCanvas: Boolean(canvas && canvasRect && canvasRect.width > 100 && canvasRect.height > 100),
      canvasSize: canvasRect
        ? { width: Math.round(canvasRect.width), height: Math.round(canvasRect.height) }
        : null,
      hasInfoButton: Boolean(infoButton),
      infoButtonSize: infoRect
        ? { width: Math.round(infoRect.width), height: Math.round(infoRect.height) }
        : null,
      infoCollidesWithControls,
      infoWrapped,
    };
  });
}

async function setTheme(page, theme) {
  await page.evaluate((t) => {
    window.localStorage.setItem('memory-atlas-theme', t);
    document.documentElement.dataset.theme = t;
  }, theme);
  await sleep(120);
}

async function navigateSection(page, sectionId) {
  await page.evaluate((id) => {
    window.location.hash = `#/${id}`;
  }, sectionId);
  await page.waitForSelector('header button[aria-haspopup="dialog"]', { timeout: 8000 });
  if (sectionId === 'memories') {
    await page.waitForSelector('canvas', { timeout: 6000 }).catch(() => {});
    await sleep(600);
  } else {
    await sleep(320);
  }
}

const TRIGGER = 'header button[aria-haspopup="dialog"]';
const POPOVER = '[role="dialog"][data-page-info="true"]';
const MODAL = '[role="dialog"][aria-modal="true"]';

/** Hard-asserted checks for overlays, real Tab focus, popover-only shift and long copy. */
async function runFocusedChecks(page) {
  const checks = [];
  const check = (name, pass, detail) => checks.push({ name, pass: Boolean(pass), detail });
  const exists = (selector) => page.evaluate((s) => document.querySelector(s) !== null, selector);
  const shot = (name) => page.screenshot({ path: join(SCREENSHOTS_DIR, `${name}.png`) });

  // Real Tab key opens on focus, and the next Tab leaves without a trap.
  await navigateSection(page, 'overview');
  let reached = false;
  for (let i = 0; i < 40 && !reached; i += 1) {
    await page.keyboard.press('Tab');
    reached = await page.evaluate((s) => document.activeElement === document.querySelector(s), TRIGGER);
  }
  await sleep(100);
  check('Tab reaches the info button and opens help', reached && (await exists(POPOVER)));
  await page.keyboard.press('Tab');
  await sleep(100);
  const left = await page.evaluate((s) => document.activeElement !== document.querySelector(s), TRIGGER);
  check('next Tab leaves the button and closes help', left && !(await exists(POPOVER)));

  // Popover-only layout shift. Input-driven entries are included on purpose.
  for (const p of PAGES) {
    await navigateSection(page, p.id);
    await sleep(700);
    const rects = () =>
      page.evaluate(() =>
        ['header', 'header h1', '#main-content'].map((s) => {
          const r = document.querySelector(s).getBoundingClientRect();
          return [r.left, r.top, r.width, r.height];
        }),
      );
    const before = await rects();
    await page.evaluate(() => {
      window.__shift = 0;
      window.__shiftObserver = new PerformanceObserver((list) => {
        for (const entry of list.getEntries()) window.__shift += entry.value;
      });
      window.__shiftObserver.observe({ type: 'layout-shift' });
    });
    await page.click(TRIGGER);
    await sleep(250);
    const opened = await exists(POPOVER);
    const during = await rects();
    await page.keyboard.press('Escape');
    await sleep(250);
    const shift = await page.evaluate(() => {
      window.__shiftObserver.disconnect();
      return window.__shift;
    });
    const same = JSON.stringify(before) === JSON.stringify(during);
    check(`${p.id}: opening help shifts nothing`, opened && same && shift === 0, { shift });
  }

  // Nothing paints over the popover, on every page, wide and narrow.
  for (const [width, height] of [[1280, 720], [390, 844]]) {
    await page.setViewport({ width, height });
    for (const p of PAGES) {
      await navigateSection(page, p.id);
      await page.click(TRIGGER);
      await sleep(250);
      const covered = await page.evaluate((s) => {
        const pop = document.querySelector(s);
        if (!pop) return ['not open'];
        const r = pop.getBoundingClientRect();
        const points = [
          [r.left + 12, r.top + 12],
          [r.right - 12, r.top + 12],
          [r.left + 12, r.bottom - 12],
          [r.right - 12, r.bottom - 12],
          [r.left + r.width / 2, r.top + r.height / 2],
        ];
        return points
          .map(([x, y]) => document.elementFromPoint(x, y))
          .filter((el) => !pop.contains(el))
          .map((el) => el?.className?.toString() ?? 'none');
      }, POPOVER);
      check(`${p.id} ${width}px: popover is topmost`, covered.length === 0, { covered });
      await page.keyboard.press('Escape');
    }
  }

  // Long copy in the description itself, on every viewport plus a short one.
  await navigateSection(page, 'overview');
  for (const vp of [...VIEWPORTS, { name: '390x420', width: 390, height: 420 }]) {
    await page.setViewport({ width: vp.width, height: vp.height });
    await sleep(150);
    await page.click(TRIGGER);
    await sleep(100);
    const result = await page.evaluate(async (s) => {
      const pop = document.querySelector(s);
      const description = document.getElementById(pop.getAttribute('aria-describedby'));
      description.firstChild.nodeValue = 'A long synthetic description that must wrap. '.repeat(9);
      await new Promise((r) => setTimeout(r, 150));
      const r = pop.getBoundingClientRect();
      return {
        width: Math.round(r.width),
        height: Math.round(r.height),
        clipped:
          r.left < 0 || r.top < 0 || r.right > window.innerWidth || r.bottom > window.innerHeight,
        overflow:
          document.documentElement.scrollWidth > document.documentElement.clientWidth ||
          pop.scrollWidth > pop.clientWidth,
      };
    }, POPOVER);
    check(`${vp.name}: long description fits`, !result.clipped && !result.overflow, result);
    if (vp.name === '390x844') await shot('long-description-390x844');
    await page.keyboard.press('Escape');
    await navigateSection(page, 'account');
    await navigateSection(page, 'overview');
  }

  // Modal and menu precedence on Memories.
  await page.setViewport({ width: 1280, height: 720 });
  await navigateSection(page, 'memories');
  await page.click(TRIGGER);
  await sleep(100);
  await page.click('#memories-header-actions button');
  await sleep(300);
  check('opening New memory closes help', (await exists(MODAL)) && !(await exists(POPOVER)));
  const box = await page.$eval(TRIGGER, (el) => {
    const r = el.getBoundingClientRect();
    return { x: r.left + r.width / 2, y: r.top + r.height / 2 };
  });
  await page.mouse.move(5, 5);
  await page.mouse.move(box.x, box.y);
  await sleep(450);
  check('hover does not open help behind a modal', !(await exists(POPOVER)));
  await shot('modal-over-help-1280x720');

  await page.goto('about:blank');
  await page.goto(`${ORIGIN}/#/memories`, { waitUntil: 'networkidle0' });
  await navigateSection(page, 'memories');
  await page.click(TRIGGER);
  await sleep(100);
  await page.click('button[aria-haspopup="menu"]');
  await sleep(150);
  check('opening the Memories menu closes help', (await exists('[role="menu"]')) && !(await exists(POPOVER)));
  await page.keyboard.press('Escape');
  await sleep(150);
  const menuFocus = await page.evaluate(
    () => document.activeElement?.getAttribute('aria-haspopup') === 'menu',
  );
  check('Escape closes the menu and returns focus to it', menuFocus && !(await exists('[role="menu"]')));
  return checks;
}

async function run() {
  const apiServer = createStubServer();
  await new Promise((resolveListen) => apiServer.listen(API_PORT, '127.0.0.1', resolveListen));

  const viteProc = spawn(
    'cmd.exe',
    [
      '/c',
      'pnpm',
      'exec',
      'vite',
      '--config',
      'apps/web/vite.config.ts',
      '--host',
      '127.0.0.1',
      '--port',
      String(WEB_PORT),
      '--strictPort',
    ],
    {
      cwd: ROOT,
      env: { ...process.env, MEMORY_ATLAS_STANDALONE: `http://127.0.0.1:${API_PORT}` },
      stdio: ['ignore', 'pipe', 'pipe'],
    },
  );

  let viteStderr = '';
  viteProc.stderr.on('data', (chunk) => {
    viteStderr += chunk.toString();
  });

  let browser;
  const consoleErrors = [];
  const pageErrors = [];
  const failedRequests = [];

  try {
    await waitFor('Vite dev server', async () => {
      const res = await fetch(ORIGIN);
      return res.ok;
    });

    browser = await puppeteer.launch({
      executablePath: CHROME,
      headless: 'new',
      args: [
        '--no-sandbox',
        '--disable-setuid-sandbox',
        '--use-gl=angle',
        '--use-angle=swiftshader',
        '--enable-unsafe-swiftshader',
      ],
    });

    const page = await browser.newPage();
    page.on('console', (msg) => {
      if (msg.type() === 'error') {
        consoleErrors.push(msg.text());
      }
    });
    page.on('response', (res) => {
      if (res.status() >= 400) {
        failedRequests.push({ status: res.status(), url: res.url() });
      }
    });
    page.on('pageerror', (err) => {
      pageErrors.push(String(err));
    });

    // Install CLS observer
    await page.evaluateOnNewDocument(() => {
      window.__clsEntries = [];
      try {
        const po = new PerformanceObserver((list) => {
          for (const entry of list.getEntries()) {
            if (!entry.hadRecentInput) {
              window.__clsEntries.push({ value: entry.value, time: entry.startTime });
            }
          }
        });
        po.observe({ type: 'layout-shift', buffered: true });
      } catch {
        // ignore if unsupported
      }
    });

    await page.setViewport({ width: 1280, height: 720 });
    await page.goto(`${ORIGIN}/#/overview`, { waitUntil: 'networkidle0' });
    await sleep(400);

    const report = {
      phase: PHASE,
      timestamp: new Date().toISOString(),
      origin: ORIGIN,
      matrix: [],
      interactions: {},
      scrollChecks: {},
      emptyStateChecks: [],
      longDescriptionCheck: null,
      consoleErrors: [],
      pageErrors: [],
    };

    if (PHASE === 'focused') {
      const checks = await runFocusedChecks(page);
      const failed = checks.filter((c) => !c.pass);
      writeFileSync(
        join(EVIDENCE_DIR, 'report.json'),
        JSON.stringify({ timestamp: report.timestamp, checks, consoleErrors, pageErrors, failedRequests }, null, 2),
      );
      console.log(JSON.stringify({ total: checks.length, failed, pageErrors, failedRequests }, null, 2));
      if (failed.length > 0 || pageErrors.length > 0) process.exitCode = 1;
      return;
    }

    if (PHASE === 'before') {
      // Capture all 8 pages at 1280x720 dark & light + 390x844 dark for before/after comparison
      for (const theme of ['dark', 'light']) {
        await setTheme(page, theme);
        for (const p of PAGES) {
          await page.setViewport({ width: 1280, height: 720 });
          await navigateSection(page, p.id);
          const layout = await measurePageLayout(page);
          await page.screenshot({
            path: join(SCREENSHOTS_DIR, `${p.id}-1280x720-${theme}.png`),
            fullPage: false,
          });
          report.matrix.push({ page: p.id, viewport: '1280x720', theme, mode: 'populated', layout });
        }
      }
      await setTheme(page, 'dark');
      await page.setViewport({ width: 390, height: 844 });
      for (const p of PAGES) {
        await navigateSection(page, p.id);
        const layout = await measurePageLayout(page);
        await page.screenshot({
          path: join(SCREENSHOTS_DIR, `${p.id}-390x844-dark.png`),
          fullPage: false,
        });
        report.matrix.push({ page: p.id, viewport: '390x844', theme: 'dark', mode: 'populated', layout });
      }
    } else {
      // Full AFTER verification:
      // 1) All 8 pages x 6 viewports x dark & light themes
      for (const vp of VIEWPORTS) {
        await page.setViewport({ width: vp.width, height: vp.height });
        for (const theme of ['dark', 'light']) {
          await setTheme(page, theme);
          for (const p of PAGES) {
            await navigateSection(page, p.id);
            const layout = await measurePageLayout(page);
            // Open popover on click and verify geometry + no clipping + no overflow
            const popoverGeom = await page.evaluate(async () => {
              const btn = document.querySelector('header button[aria-haspopup="dialog"]');
              if (!btn) return { found: false };
              btn.click();
              await new Promise((r) => setTimeout(r, 80));
              const pop = document.querySelector('[role="dialog"][data-page-info="true"]');
              if (!pop) return { found: true, opened: false };
              const rect = pop.getBoundingClientRect();
              const clipped =
                rect.left < 0 ||
                rect.top < 0 ||
                rect.right > window.innerWidth + 1 ||
                rect.bottom > window.innerHeight + 1;
              const horizontalOverflowWithPopover =
                document.documentElement.scrollWidth > document.documentElement.clientWidth + 1;
              const text = (pop.textContent ?? '').trim();
              // Close again
              btn.click();
              await new Promise((r) => setTimeout(r, 40));
              return {
                found: true,
                opened: true,
                rect: {
                  left: Math.round(rect.left),
                  top: Math.round(rect.top),
                  width: Math.round(rect.width),
                  height: Math.round(rect.height),
                  right: Math.round(rect.right),
                  bottom: Math.round(rect.bottom),
                },
                clipped,
                horizontalOverflowWithPopover,
                textLength: text.length,
                text,
              };
            });

            // Save representative screenshots:
            // All 8 pages at 1280x720 (dark & light) + 390x844 (dark) + overview/memories/proposals popover open
            if (
              vp.name === '1280x720' ||
              (vp.name === '390x844' && theme === 'dark') ||
              (vp.name === '1920x1080' && theme === 'dark' && (p.id === 'overview' || p.id === 'memories')) ||
              (vp.name === '1024x768' && theme === 'light' && (p.id === 'proposals' || p.id === 'projects'))
            ) {
              await page.screenshot({
                path: join(SCREENSHOTS_DIR, `${p.id}-${vp.name}-${theme}.png`),
                fullPage: false,
              });
            }

            report.matrix.push({
              page: p.id,
              viewport: vp.name,
              theme,
              mode: 'populated',
              layout,
              popoverGeom,
            });
          }
        }
      }

      // 2) Capture popover-open screenshots (dark & light desktop + 390px mobile)
      await page.setViewport({ width: 1280, height: 720 });
      for (const theme of ['dark', 'light']) {
        await setTheme(page, theme);
        for (const pid of ['overview', 'memories', 'proposals']) {
          await navigateSection(page, pid);
          await page.click('header button[aria-haspopup="dialog"]');
          await sleep(120);
          await page.screenshot({
            path: join(SCREENSHOTS_DIR, `${pid}-popover-1280x720-${theme}.png`),
            fullPage: false,
          });
          await page.keyboard.press('Escape');
          await sleep(80);
        }
      }
      await page.setViewport({ width: 390, height: 844 });
      await setTheme(page, 'dark');
      await navigateSection(page, 'memories');
      const memoriesTitleFit = await page.evaluate(() => {
        const title = document.querySelector('header h1');
        if (!title) return { ok: false };
        return {
          ok: title.scrollWidth <= title.clientWidth + 1,
          text: (title.textContent ?? '').trim(),
          scrollWidth: title.scrollWidth,
          clientWidth: title.clientWidth,
        };
      });
      await page.click('header button[aria-haspopup="dialog"]');
      await sleep(120);
      await page.screenshot({
        path: join(SCREENSHOTS_DIR, `memories-popover-390x844-dark.png`),
        fullPage: false,
      });
      await page.keyboard.press('Escape');
      await sleep(80);

      // 3) Interactive behavior verification in real Chrome at 1280x720
      await page.setViewport({ width: 1280, height: 720 });
      await setTheme(page, 'dark');
      await navigateSection(page, 'overview');

      // 3a) Hover delay (~250ms): not open immediately at 80ms, open after 340ms
      const btnBox = await page.$eval('header button[aria-haspopup="dialog"]', (el) => {
        const r = el.getBoundingClientRect();
        return { x: r.left + r.width / 2, y: r.top + r.height / 2 };
      });
      await page.mouse.move(10, 10);
      await sleep(100);
      await page.mouse.move(btnBox.x, btnBox.y);
      await sleep(80);
      const openAt80ms = await page.evaluate(
        () => Boolean(document.querySelector('[role="dialog"][data-page-info="true"]')),
      );
      await sleep(280);
      const openAt360ms = await page.evaluate(
        () => Boolean(document.querySelector('[role="dialog"][data-page-info="true"]')),
      );

      // 3b) Move pointer into popover without premature dismissal
      const popBox = await page.$eval('[role="dialog"][data-page-info="true"]', (el) => {
        const r = el.getBoundingClientRect();
        return { x: r.left + r.width / 2, y: r.top + r.height / 2 };
      });
      await page.mouse.move(popBox.x, popBox.y);
      await sleep(260);
      const staysOpenInPopover = await page.evaluate(
        () => Boolean(document.querySelector('[role="dialog"][data-page-info="true"]')),
      );

      // Move pointer away -> dismisses
      await page.mouse.move(500, 500);
      await sleep(300);
      const dismissedAfterLeave = await page.evaluate(
        () => !document.querySelector('[role="dialog"][data-page-info="true"]'),
      );

      // 3c) Click to pin -> stays open after pointer leaves, closes on Escape and returns focus
      await page.mouse.click(btnBox.x, btnBox.y);
      await sleep(80);
      await page.mouse.move(600, 500);
      await sleep(300);
      const pinnedStaysOpen = await page.evaluate(
        () => Boolean(document.querySelector('[role="dialog"][data-page-info="true"]')),
      );
      await page.keyboard.press('Escape');
      await sleep(80);
      const closedOnEscape = await page.evaluate(() => {
        const pop = document.querySelector('[role="dialog"][data-page-info="true"]');
        const btn = document.querySelector('header button[aria-haspopup="dialog"]');
        return { closed: !pop, focusReturned: document.activeElement === btn };
      });

      // 3d) Outside click dismissal when pinned
      await page.mouse.click(btnBox.x, btnBox.y);
      await sleep(80);
      await page.mouse.click(700, 400);
      await sleep(80);
      const closedOnOutsideClick = await page.evaluate(
        () => !document.querySelector('[role="dialog"][data-page-info="true"]'),
      );

      // 3e) Route change dismisses popover & updates content (no stale content)
      await page.mouse.click(btnBox.x, btnBox.y);
      await sleep(80);
      const overviewText = await page.$eval(
        '[role="dialog"][data-page-info="true"]',
        (el) => (el.textContent ?? '').trim(),
      );
      await navigateSection(page, 'projects');
      const dismissedOnRouteChange = await page.evaluate(
        () => !document.querySelector('[role="dialog"][data-page-info="true"]'),
      );
      await page.click('header button[aria-haspopup="dialog"]');
      await sleep(80);
      const projectsText = await page.$eval(
        '[role="dialog"][data-page-info="true"]',
        (el) => (el.textContent ?? '').trim(),
      );
      await page.keyboard.press('Escape');

      // 3e-extra) Keyboard focus, Enter/Space pinning, and reduced motion check
      await navigateSection(page, 'account');
      await page.evaluate(() => {
        if (document.activeElement instanceof HTMLElement) document.activeElement.blur();
      });
      await page.focus('header button[aria-haspopup="dialog"]');
      await sleep(80);
      const keyboardFocusOpens = await page.evaluate(
        () => Boolean(document.querySelector('[role="dialog"][data-page-info="true"]')),
      );
      await page.keyboard.press('Enter');
      await sleep(60);
      const enterPins = await page.evaluate(() =>
        document.querySelector('[role="dialog"][data-page-info="true"]')?.getAttribute('data-pinned') === 'true',
      );
      await page.keyboard.press('Space');
      await sleep(60);
      const spaceUnpins = await page.evaluate(
        () => !document.querySelector('[role="dialog"][data-page-info="true"]'),
      );

      // Touch tap test at 390x844
      await page.setViewport({ width: 390, height: 844, hasTouch: true, isMobile: true });
      await navigateSection(page, 'overview');
      const mobileBtnBox = await page.$eval('header button[aria-haspopup="dialog"]', (el) => {
        const r = el.getBoundingClientRect();
        return { x: r.left + r.width / 2, y: r.top + r.height / 2 };
      });
      await page.touchscreen.tap(mobileBtnBox.x, mobileBtnBox.y);
      await sleep(100);
      const touchTapOpens = await page.evaluate(
        () => Boolean(document.querySelector('[role="dialog"][data-page-info="true"]')),
      );
      await page.touchscreen.tap(200, 420);
      await sleep(100);
      const touchOutsideDismisses = await page.evaluate(
        () => !document.querySelector('[role="dialog"][data-page-info="true"]'),
      );
      await page.setViewport({ width: 1280, height: 720, hasTouch: false, isMobile: false });

      // Reduced motion check
      await page.emulateMediaFeatures([{ name: 'prefers-reduced-motion', value: 'reduce' }]);
      await navigateSection(page, 'overview');
      await page.click('header button[aria-haspopup="dialog"]');
      await sleep(80);
      const reducedMotionAnimation = await page.evaluate(() => {
        const pop = document.querySelector('[role="dialog"][data-page-info="true"]');
        if (!pop) return null;
        const cs = getComputedStyle(pop);
        return { animationName: cs.animationName, animationDuration: cs.animationDuration };
      });
      await page.keyboard.press('Escape');
      await page.emulateMediaFeatures([]);

      // 3f) No conflicting overlay with MemoriesMenu
      await navigateSection(page, 'memories');
      await page.click('header button[aria-haspopup="dialog"]');
      await sleep(80);
      await page.click('button[aria-haspopup="menu"]');
      await sleep(100);
      const memoriesMenuCoexistence = await page.evaluate(() => ({
        pageInfoOpen: Boolean(document.querySelector('[role="dialog"][data-page-info="true"]')),
        memoriesMenuOpen: Boolean(document.querySelector('[role="menu"]')),
      }));
      await page.keyboard.press('Escape');
      await sleep(80);

      // 3g) Long description stress test (inject long text temporarily in DOM and verify clamping/wrapping)
      await navigateSection(page, 'overview');
      await page.setViewport({ width: 390, height: 844 });
      await page.click('header button[aria-haspopup="dialog"]');
      await sleep(80);
      const longDescriptionCheck = await page.evaluate(() => {
        const pop = document.querySelector('[role="dialog"][data-page-info="true"]');
        if (!pop) return { ok: false };
        const p = pop.querySelector('p');
        const original = p?.textContent ?? '';
        if (p) {
          p.textContent =
            'This is an intentionally long synthetic contextual description designed to verify that the PageInfo popover wraps cleanly, respects responsive viewport width constraints, avoids horizontal overflow, and never clips off screen on narrow 390px viewports even when an entry grows beyond two sentences.';
        }
        const rect = pop.getBoundingClientRect();
        const overflow =
          document.documentElement.scrollWidth > document.documentElement.clientWidth + 1;
        const clipped =
          rect.left < 0 ||
          rect.top < 0 ||
          rect.right > window.innerWidth + 1 ||
          rect.bottom > window.innerHeight + 1;
        if (p) p.textContent = original;
        return {
          ok: !overflow && !clipped && rect.width <= 374,
          width: Math.round(rect.width),
          height: Math.round(rect.height),
          overflow,
          clipped,
        };
      });
      await page.keyboard.press('Escape');

      // 3h) Scrolling check: normal document scroll outside Memories vs locked viewport on Memories
      await page.setViewport({ width: 1280, height: 600 });
      await navigateSection(page, 'search');
      const searchScroll = await page.evaluate(() => {
        window.scrollTo(0, 220);
        return {
          scrollHeight: document.documentElement.scrollHeight,
          clientHeight: document.documentElement.clientHeight,
          scrollY: Math.round(window.scrollY),
          bodyOverflow: getComputedStyle(document.body).overflow,
        };
      });
      await navigateSection(page, 'memories');
      const memoriesScroll = await page.evaluate(() => {
        const rootDiv = document.querySelector('#root > div');
        const canvas = document.querySelector('canvas');
        const r = canvas?.getBoundingClientRect();
        return {
          rootOverflow: rootDiv ? getComputedStyle(rootDiv).overflow : null,
          rootHeight: rootDiv ? Math.round(rootDiv.getBoundingClientRect().height) : null,
          viewportHeight: window.innerHeight,
          canvasVisible: Boolean(r && r.width > 200 && r.height > 200),
        };
      });

      // 4) Empty-state verification across all 8 pages, viewports, and themes
      await fetch(`http://127.0.0.1:${API_PORT}/__mode?mode=empty`, { method: 'POST' });
      await page.goto(`${ORIGIN}/#/overview`, { waitUntil: 'networkidle0' });
      await sleep(300);
      for (const vp of VIEWPORTS) {
        await page.setViewport({ width: vp.width, height: vp.height });
        for (const theme of ['dark', 'light']) {
          await setTheme(page, theme);
          for (const p of PAGES) {
            await navigateSection(page, p.id);
            const layout = await measurePageLayout(page);
            report.emptyStateChecks.push({
              page: p.id,
              viewport: vp.name,
              theme,
              layout,
            });
          }
        }
      }
      await fetch(`http://127.0.0.1:${API_PORT}/__mode?mode=populated`, { method: 'POST' });

      const clsTotal = await page.evaluate(() =>
        (window.__clsEntries ?? []).reduce((sum, e) => sum + e.value, 0),
      );

      report.interactions = {
        openAt80ms,
        openAt360ms,
        staysOpenInPopover,
        dismissedAfterLeave,
        pinnedStaysOpen,
        closedOnEscape,
        closedOnOutsideClick,
        dismissedOnRouteChange,
        distinctCopyAfterRoute: overviewText !== projectsText && overviewText.length > 20 && projectsText.length > 20,
        keyboardFocusOpens,
        enterPins,
        spaceUnpins,
        touchTapOpens,
        touchOutsideDismisses,
        reducedMotionAnimation,
        memoriesMenuCoexistence,
        clsTotal,
      };
      report.longDescriptionCheck = longDescriptionCheck;
      report.memoriesTitleFit = memoriesTitleFit;
      report.scrollChecks = { searchScroll, memoriesScroll };
    }

    report.consoleErrors = consoleErrors;
    report.failedRequests = failedRequests;
    report.pageErrors = pageErrors;

    // Compare against before report if running after
    if (PHASE === 'after') {
      const beforePath = join(ROOT, 'docs', 'implementation', 'ma-ux-01-evidence', 'before', 'report.json');
      if (existsSync(beforePath)) {
        const before = JSON.parse(readFileSync(beforePath, 'utf8'));
        const deltas = [];
        for (const p of PAGES) {
          const b = before.matrix.find(
            (row) => row.page === p.id && row.viewport === '1280x720' && row.theme === 'dark',
          );
          const a = report.matrix.find(
            (row) => row.page === p.id && row.viewport === '1280x720' && row.theme === 'dark',
          );
          if (b && a) {
            deltas.push({
              page: p.id,
              beforeFirstSectionTop: b.layout.firstSectionTop,
              afterFirstSectionTop: a.layout.firstSectionTop,
              verticalSpaceRecoveredPx:
                b.layout.firstSectionTop !== null && a.layout.firstSectionTop !== null
                  ? b.layout.firstSectionTop - a.layout.firstSectionTop
                  : null,
              beforeViewHeaders: b.layout.viewHeaderCount,
              afterViewHeaders: a.layout.viewHeaderCount,
              beforeDuplicateH2: b.layout.duplicateH2Count,
              afterDuplicateH2: a.layout.duplicateH2Count,
            });
          }
        }
        report.beforeAfterDeltas = deltas;
      }
    }

    const reportPath = join(EVIDENCE_DIR, 'report.json');
    writeFileSync(reportPath, JSON.stringify(report, null, 2), 'utf8');
    console.log(JSON.stringify({ phase: PHASE, reportPath, matrixRows: report.matrix.length, consoleErrors: consoleErrors.length, pageErrors: pageErrors.length, interactions: report.interactions, beforeAfterDeltas: report.beforeAfterDeltas }, null, 2));

    if (pageErrors.length > 0) {
      console.error('Page errors detected:', pageErrors);
      process.exitCode = 1;
    }
    if (PHASE === 'after') {
      if (!report.interactions?.keyboardFocusOpens) {
        console.error('Keyboard focus did not open PageInfo');
        process.exitCode = 1;
      }
      if (!report.interactions?.dismissedOnRouteChange) {
        console.error('PageInfo stayed open after route change');
        process.exitCode = 1;
      }
      if (!report.memoriesTitleFit?.ok) {
        console.error('Memories title is truncated at 390px', report.memoriesTitleFit);
        process.exitCode = 1;
      }
    }
  } finally {
    if (browser) await browser.close();
    viteProc.kill('SIGTERM');
    if (process.platform === 'win32') {
      spawnSync(
        'powershell.exe',
        [
          '-NoProfile',
          '-Command',
          `Get-NetTCPConnection -LocalPort ${WEB_PORT} -State Listen -ErrorAction SilentlyContinue | Select-Object -ExpandProperty OwningProcess -Unique | ForEach-Object { Stop-Process -Id $_ -Force -ErrorAction SilentlyContinue }`,
        ],
        { stdio: 'ignore' },
      );
    }
    apiServer.close();
    if (viteStderr.trim().length > 0 && process.exitCode) {
      console.error('Vite stderr:', viteStderr);
    }
  }
}

run().catch((err) => {
  console.error(err);
  process.exit(1);
});
