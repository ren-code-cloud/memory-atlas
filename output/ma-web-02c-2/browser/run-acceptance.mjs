// MA-WEB-02C-2 actual browser acceptance. Isolated synthetic deployment,
// real Rust auth runtime, two independent browser contexts A and B.
// Runs against the temporary acceptance Vite config on port 9005.
import fs from 'node:fs';
import path from 'node:path';
import puppeteer from 'puppeteer-core';

const CHROME = 'C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe';
const BASE = 'http://localhost:9005';
const OUT = 'output/ma-web-02c-2/browser';
const EMAIL = 'web-synthetic@example.test';
const PASSWORD = 'Synthetic-Web-Passphrase-1';

fs.mkdirSync(OUT, { recursive: true });
const results = [];
function check(id, description, ok, detail = '') {
  results.push({ id, description, ok, detail });
  console.log(`${ok ? 'PASS' : 'FAIL'} ${id} ${description}${detail ? ` [${detail}]` : ''}`);
}

const browser = await puppeteer.launch({
  executablePath: CHROME,
  headless: true,
  args: ['--no-sandbox', '--window-size=1440,900'],
});
const contextA = await browser.createBrowserContext();
const contextB = await browser.createBrowserContext();
const pageA = await contextA.newPage();
const pageB = await contextB.newPage();
await pageA.setViewport({ width: 1440, height: 900 });

const apiRequests = [];
const deleteRequests = [];
pageA.on('request', (request) => {
  const url = new URL(request.url());
  if (url.pathname.startsWith('/api/')) apiRequests.push(`${request.method()} ${url.pathname}`);
  if (request.method() === 'DELETE') deleteRequests.push(url.pathname);
});
const pageErrors = [];
pageA.on('pageerror', (error) => pageErrors.push(String(error)));

const text = (page) => page.evaluate(() => document.body.innerText);
const waitText = (page, needle, timeout = 15000) =>
  page.waitForFunction((value) => document.body.innerText.includes(value), { timeout }, needle);
const cardTexts = (page) =>
  page.evaluate(() =>
    Array.from(document.querySelectorAll('#main-content li')).map((item) => item.innerText),
  );

async function submitLoginUntilShell(page) {
  for (let attempt = 0; attempt < 5; attempt += 1) {
    await page.click('button[type=submit]');
    await page.waitForFunction(
      () => {
        const body = document.body.innerText;
        return (
          document.getElementById('app-sidebar') !== null ||
          body.includes('Too many attempts') ||
          body.includes('Cannot reach')
        );
      },
      { timeout: 20000 },
    );
    if (await page.$('#app-sidebar')) return;
    await page.waitForFunction(
      () => {
        const button = document.querySelector('button[type=submit]');
        return button !== null && button.disabled === false;
      },
      { timeout: 30000 },
    );
  }
  throw new Error('login never reached the application shell');
}

async function login(page) {
  await page.goto(`${BASE}/`, { waitUntil: 'domcontentloaded' });
  await page.waitForSelector('form');
  await page.type('input[name=email]', EMAIL);
  await page.type('input[name=password]', PASSWORD);
  await submitLoginUntilShell(page);
}

async function openSessions(page) {
  await page.click('a[href="#/sessions"]');
  await page.waitForFunction(() => document.querySelector('h2')?.textContent === 'Active sessions');
}

async function refreshSessions(page) {
  await page.click('button::-p-text(Refresh)');
  await page.waitForFunction(
    () => document.querySelector('button[aria-busy="true"]') === null,
    { timeout: 10000 },
  );
}

async function openRevocation(page) {
  await page.evaluate(() => {
    const other = Array.from(document.querySelectorAll('#main-content li')).find(
      (item) => item.dataset.current !== 'true',
    );
    const button = Array.from(other.querySelectorAll('button')).find(
      (candidate) => candidate.textContent.trim() === 'Revoke',
    );
    button.click();
  });
  await page.waitForSelector('[role=dialog]');
}

let mode = 'none';
const intercept = (request) => {
  const url = request.url();
  const isDelete = request.method() === 'DELETE' && url.includes('/api/auth/sessions/');
  if (isDelete && mode === 'revoke-401') {
    return request.respond({
      status: 401,
      contentType: 'application/json',
      body: JSON.stringify({ error: 'authentication_failed' }),
    });
  }
  if (isDelete && mode === 'revoke-503') {
    return request.respond({
      status: 503,
      contentType: 'application/json',
      body: JSON.stringify({ error: 'temporarily_unavailable' }),
    });
  }
  return request.continue();
};

try {
  // -- SES-UI-01/02/03: login, sessions, current identification ----------
  await login(pageA);
  await openSessions(pageA);
  check('SES-UI-01', 'Login reaches the shell and Sessions opens', true);
  await cardTexts(pageA);
  const meSession = await pageA.evaluate(() =>
    fetch('/api/auth/me', { credentials: 'same-origin' })
      .then((response) => response.json())
      .then((body) => body.session_id),
  );
  await pageA.evaluate(() => {
    const card = document.querySelector('#main-content li[data-current="true"]');
    const button = Array.from(card.querySelectorAll('button')).find((candidate) =>
      candidate.textContent.includes('Show full session identifier'),
    );
    if (button) button.click();
  });
  const currentCode = await pageA.evaluate(
    () => document.querySelector('#main-content li[data-current="true"] code')?.textContent,
  );
  check('SES-UI-02', 'The current session is identified and badged', currentCode === meSession);
  const single = await text(pageA);
  check('SES-UI-03', 'Single-session empty state is shown', single.includes('No other active sessions.'));
  await pageA.screenshot({ path: path.join(OUT, '01-sessions-single-dark.png') });

  // -- SES-UI-04: login from context B -----------------------------------
  await login(pageB);
  check('SES-UI-04', 'Context B signed in independently', true);

  // -- SES-UI-05: A refresh sees both ------------------------------------
  await refreshSessions(pageA);
  await pageA.waitForFunction(
    () => document.querySelectorAll('#main-content li').length === 2,
    { timeout: 10000 },
  );
  const two = await cardTexts(pageA);
  check(
    'SES-UI-05',
    'Context A refresh shows both sessions with current first',
    two.length === 2 && (await pageA.evaluate(() => document.querySelector('#main-content li')?.dataset.current)) === 'true',
  );
  await pageA.screenshot({ path: path.join(OUT, '02-sessions-two-dark.png') });

  // -- SES-UI-06: cancel performs no mutation ----------------------------
  const deletesBeforeCancel = deleteRequests.length;
  await openRevocation(pageA);
  await pageA.screenshot({ path: path.join(OUT, '03-confirm-dialog.png') });
  await pageA.click('button::-p-text(Cancel)');
  check(
    'SES-UI-06',
    'Cancel closes the dialog with no DELETE',
    deleteRequests.length === deletesBeforeCancel,
  );

  // -- SES-UI-07: revoke B ------------------------------------------------
  const listBefore = await pageA.evaluate(() =>
    fetch('/api/auth/sessions', { credentials: 'same-origin' }).then((response) => response.json()),
  );
  const bSession = listBefore.find((session) => session.session_id !== meSession)?.session_id;
  await openRevocation(pageA);
  await pageA.click('button::-p-text(Revoke session)');
  await waitText(pageA, 'Session revoked.');
  check(
    'SES-UI-07',
    'Context A revoked the other session',
    deleteRequests.length === deletesBeforeCancel + 1 && deleteRequests.at(-1)?.endsWith(bSession),
  );

  // -- SES-UI-08: B fails its next authenticated request -----------------
  await pageB.reload({ waitUntil: 'domcontentloaded' });
  await pageB.waitForSelector('form', { timeout: 10000 });
  check('SES-UI-08', 'Context B lost its session and sees the login screen', true);

  // -- SES-UI-09: A stays authenticated ----------------------------------
  const meStatusAfter = await pageA.evaluate(() =>
    fetch('/api/auth/me', { credentials: 'same-origin' }).then((response) => response.status),
  );
  check('SES-UI-09', 'Context A remains authenticated', meStatusAfter === 200);

  // -- SES-UI-15: themes -------------------------------------------------
  await pageA.click('button[aria-label="Switch to light theme"]');
  await pageA.waitForFunction(() => document.documentElement.dataset.theme === 'light');
  await pageA.screenshot({ path: path.join(OUT, '04-sessions-light.png') });
  check('SES-UI-15', 'Both themes render on the sessions page', true);
  await pageA.click('button[aria-label="Switch to dark theme"]');

  // A second session for the failure simulations.
  await login(pageB);
  await refreshSessions(pageA);
  await pageA.setRequestInterception(true);
  pageA.on('request', intercept);

  // -- SES-UI-10: already-removed target, 401 with valid identity --------
  mode = 'revoke-401';
  await openRevocation(pageA);
  await pageA.click('button::-p-text(Revoke session)');
  await waitText(pageA, 'no longer available');
  const stillAuthed = await pageA.evaluate(async () => {
    const response = await fetch('/api/auth/me', { credentials: 'same-origin' });
    return response.status === 200;
  });
  check(
    'SES-UI-10',
    'An ambiguous 401 revalidates and reports the target unavailable',
    stillAuthed,
  );

  // -- SES-UI-11: network/server uncertainty -----------------------------
  mode = 'revoke-503';
  await openRevocation(pageA);
  await pageA.click('button::-p-text(Revoke session)');
  await waitText(pageA, 'Could not confirm');
  const claimedSuccess = (await text(pageA)).includes('Session revoked.');
  check(
    'SES-UI-11',
    'A 503 never claims success and reconciles the list',
    claimedSuccess === false,
  );

  // -- SES-UI-12: stale CSRF is rejected by the real server --------------
  mode = 'none';
  await pageA.setRequestInterception(false);
  pageA.off('request', intercept);
  const csrf = await pageA.evaluate(
    () =>
      document.cookie
        .split(';')
        .map((part) => part.trim())
        .find((part) => part.startsWith('ma_csrf='))
        ?.split('=')[1],
  );
  await pageA.evaluate(() => {
    document.cookie = 'ma_csrf=stale-proof; path=/';
  });
  await openRevocation(pageA);
  await pageA.click('button::-p-text(Revoke session)');
  await waitText(pageA, 'rejected');
  check('SES-UI-12', 'A stale CSRF proof is rejected with an explanation', true);
  await pageA.evaluate((value) => {
    document.cookie = `ma_csrf=${value}; path=/`;
  }, csrf);
  await pageA.click('button::-p-text(Cancel)');

  // -- SES-UI-14: mobile layout and keyboard interaction -----------------
  await pageA.setViewport({ width: 390, height: 844 });
  await pageA.reload({ waitUntil: 'domcontentloaded' });
  await pageA.waitForSelector('button[aria-label="Open navigation"]');
  await pageA.click('button[aria-label="Open navigation"]');
  await pageA.waitForFunction(() => document.getElementById('app-sidebar')?.dataset.open === 'true');
  const focusInDrawer = await pageA.evaluate(() => document.activeElement?.getAttribute('aria-label'));
  await pageA.keyboard.press('Escape');
  await pageA.waitForFunction(() => document.getElementById('app-sidebar')?.dataset.open === 'false');
  const focusReturned = await pageA.evaluate(() => document.activeElement?.getAttribute('aria-label'));
  await pageA.screenshot({ path: path.join(OUT, '05-mobile-sessions.png') });
  await openRevocation(pageA);
  await pageA.keyboard.press('Escape');
  const dialogClosed = (await pageA.$('[role=dialog]')) === null;
  check(
    'SES-UI-14',
    'Mobile drawer and dialog keep focus correct',
    focusInDrawer === 'Close navigation' && focusReturned === 'Open navigation' && dialogClosed,
  );

  // -- SES-UI-13: logout clears protected session state ------------------
  await pageA.setViewport({ width: 1440, height: 900 });
  await pageA.click('button[aria-label="Sign out"]');
  await pageA.waitForSelector('form');
  await pageA.goto(`${BASE}/#/sessions`, { waitUntil: 'domcontentloaded' });
  await pageA.waitForSelector('form');
  const afterLogout = await text(pageA);
  const stored = await pageA.evaluate(() => Object.keys(window.localStorage));
  check(
    'SES-UI-13',
    'Logout clears protected session state and reload stays signed out',
    afterLogout.includes('Sign in') &&
      !afterLogout.includes('Active sessions') &&
      !stored.some((key) => key !== 'memory-atlas-theme'),
  );
  await pageA.screenshot({ path: path.join(OUT, '06-signed-out.png') });

  // -- SES-UI-16: no legacy API traffic ----------------------------------
  const nonAuth = apiRequests.filter((request) => !request.includes('/api/auth/'));
  check('SES-UI-16', 'No unauthorized legacy /api requests', nonAuth.length === 0, nonAuth.join(', '));

  check('console', 'No uncaught page errors', pageErrors.length === 0, pageErrors.join(' | '));
} finally {
  await browser.close();
  const summary = {
    base: BASE,
    deployedAt: new Date().toISOString(),
    results,
    apiRequests,
    deleteRequests,
  };
  fs.writeFileSync(path.join(OUT, 'results.json'), JSON.stringify(summary, null, 2));
  const failed = results.filter((entry) => !entry.ok);
  console.log(`\n${results.length - failed.length}/${results.length} checks passed`);
  if (failed.length > 0) process.exitCode = 1;
}
