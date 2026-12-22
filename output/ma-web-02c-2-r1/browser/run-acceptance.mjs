// MA-WEB-02C-2-R1 actual browser acceptance. Isolated synthetic deployment,
// real Rust auth runtime, two independent browser contexts A and B.
// Intercepted failures are labeled; everything else is real server behavior.
import fs from 'node:fs';
import path from 'node:path';
import puppeteer from 'puppeteer-core';

const CHROME = 'C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe';
const BASE = 'http://localhost:9005';
const OUT = 'output/ma-web-02c-2-r1/browser';
const EMAIL = 'web-synthetic@example.test';
const PASSWORD = 'Synthetic-Web-Passphrase-1';
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

fs.mkdirSync(OUT, { recursive: true });
const results = [];
function check(id, description, ok, detail = '') {
  results.push({ id, description, ok, detail, intercepted: detail.includes('intercepted') });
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
await pageB.setViewport({ width: 1440, height: 900 });

function track(page) {
  const log = [];
  page.on('request', (request) => {
    const url = new URL(request.url());
    if (url.pathname.startsWith('/api/')) log.push(`${request.method()} ${url.pathname}`);
  });
  return log;
}
const requestsA = track(pageA);
const requestsB = track(pageB);
const pageErrors = [];
pageA.on('pageerror', (error) => pageErrors.push(`A ${error}`));
pageB.on('pageerror', (error) => pageErrors.push(`B ${error}`));

const text = (page) => page.evaluate(() => document.body.innerText);
const waitText = (page, needle, timeout = 15000) =>
  page.waitForFunction((value) => document.body.innerText.includes(value), { timeout }, needle);
const count = (log, needle) => log.filter((entry) => entry.includes(needle)).length;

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
  await page.waitForFunction(() => document.querySelector('button[aria-busy="true"]') === null, {
    timeout: 10000,
  });
}

async function cardCount(page) {
  return page.evaluate(() => document.querySelectorAll('#main-content li').length);
}

let mode = 'none';
const intercept = (request) => {
  const url = request.url();
  const isList = request.method() === 'GET' && url.endsWith('/api/auth/sessions');
  const isDelete = request.method() === 'DELETE' && url.includes('/api/auth/sessions/');
  const fail = (status, body) => {
    mode = 'none';
    return request.respond({ status, contentType: 'application/json', body: JSON.stringify(body) });
  };
  if (isList && mode === 'list-503') return fail(503, { error: 'temporarily_unavailable' });
  if (isList && mode === 'list-500') return fail(500, { error: 'authentication_failed' });
  if (isList && mode === 'post-revoke-list-503') {
    return fail(503, { error: 'temporarily_unavailable' });
  }
  if (isDelete && mode === 'delete-503') return fail(503, { error: 'temporarily_unavailable' });
  return request.continue();
};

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

try {
  // ============ Mandatory real-server scenario ==========================
  await login(pageA);
  await login(pageB);
  await openSessions(pageA);
  await openSessions(pageB);
  await refreshSessions(pageA);
  await refreshSessions(pageB);
  check(
    'MAND-01/02',
    'A and B are signed in independently and both display active sessions',
    (await cardCount(pageA)) === 2 && (await cardCount(pageB)) === 2,
  );
  await pageA.screenshot({ path: path.join(OUT, '01-both-sessions.png') });

  // A revokes B through the real UI.
  await openRevocation(pageA);
  await pageA.click('button::-p-text(Revoke session)');
  await waitText(pageA, 'Session revoked.');
  check('MAND-03', 'Context A revoked the other session', true);

  // B clicks the actual in-page Refresh button. No reload, no navigation.
  const bUrlBefore = pageB.url();
  await pageB.click('button::-p-text(Refresh)');
  await waitText(pageB, 'Sign in');
  const bUrlAfter = pageB.url();
  check(
    'MAND-04/05',
    'In-page Refresh (no reload) reaches the sign-in state',
    bUrlBefore === bUrlAfter,
  );
  const bBody = await text(pageB);
  check(
    'MAND-06',
    'Expired-session notice is shown',
    bBody.includes('Your session expired. Sign in again.'),
  );
  const bCards = await cardCount(pageB);
  const bRevokes = await pageB.evaluate(
    () => document.querySelectorAll('#main-content button, [role=dialog]').length,
  );
  check('MAND-07', 'Zero protected session cards and revoke controls', bCards === 0 && bRevokes === 0);
  await pageB.screenshot({ path: path.join(OUT, '02-b-expired.png') });

  const aStatus = await pageA.evaluate(() =>
    fetch('/api/auth/me', { credentials: 'same-origin' }).then((response) => response.status),
  );
  check('MAND-08', 'Context A remains authenticated and operational', aStatus === 200);

  await sleep(500);
  const bStillSignedOut = (await text(pageB)).includes('Sign in') && (await cardCount(pageB)) === 0;
  await pageB.goto(`${BASE}/#/sessions`, { waitUntil: 'domcontentloaded' });
  await pageB.waitForSelector('form');
  check(
    'MAND-09',
    'No stale response restores protected UI in context B',
    bStillSignedOut && (await cardCount(pageB)) === 0,
  );

  // A target session exists for the intercepted scenarios that follow.
  await login(pageB);
  await refreshSessions(pageA);

  // ============ Intercepted additional scenarios =======================
  await pageA.setRequestInterception(true);
  pageA.on('request', intercept);

  // Valid authentication with an intercepted list 503.
  mode = 'list-503';
  await refreshSessions(pageA);
  const warningVisible = (await text(pageA)).includes('last known list');
  const revokeDisabled = await pageA.evaluate(() => {
    const button = Array.from(document.querySelectorAll('#main-content button')).find(
      (candidate) => candidate.textContent.trim() === 'Revoke',
    );
    return button?.disabled === true;
  });
  check(
    'INT-503',
    'Cached list plus 503 shows a warning and disables revocation',
    warningVisible && revokeDisabled,
    '503 intercepted',
  );
  await pageA.screenshot({ path: path.join(OUT, '03-stale-warning.png') });

  // Successful manual recovery after interception ends.
  await pageA.click('button::-p-text(Try again)');
  await pageA.waitForFunction(() => !document.body.innerText.includes('last known list'), {
    timeout: 10000,
  });
  const recoveredEnabled = await pageA.evaluate(() => {
    const button = Array.from(document.querySelectorAll('#main-content button')).find(
      (candidate) => candidate.textContent.trim() === 'Revoke',
    );
    return button?.disabled === false;
  });
  check('INT-RECOVER', 'Manual retry restores fresh data and actions', recoveredEnabled);
  await pageA.screenshot({ path: path.join(OUT, '04-recovered.png') });

  // Ambiguous 500 with a real bounded /me validation.
  const meBefore = count(requestsA, '/api/auth/me');
  mode = 'list-500';
  await refreshSessions(pageA);
  await waitText(pageA, 're-checked');
  const meAfter = count(requestsA, '/api/auth/me');
  check(
    'INT-500',
    'Ambiguous list 500 triggers exactly one /me revalidation and keeps the user',
    meAfter === meBefore + 1 && (await pageA.$('#app-sidebar')) !== null,
    '500 intercepted, /me real',
  );
  await pageA.click('button::-p-text(Try again)');
  await pageA.waitForFunction(() => !document.body.innerText.includes('last known list'));

  // DELETE 503: never claim success.
  mode = 'delete-503';
  await openRevocation(pageA);
  await pageA.click('button::-p-text(Revoke session)');
  await waitText(pageA, 'Could not confirm');
  const claimed = (await text(pageA)).includes('Session revoked.');
  check('INT-DELETE-503', 'A DELETE 503 never claims revocation', claimed === false, '503 intercepted');
  await pageA.screenshot({ path: path.join(OUT, '05-delete-uncertain.png') });

  // Real 204 followed by an intercepted list failure.
  mode = 'post-revoke-list-503';
  await openRevocation(pageA);
  await pageA.click('button::-p-text(Revoke session)');
  await waitText(pageA, 'revoked, but the list could not be refreshed');
  check(
    'INT-POST-204',
    'Confirmed revocation is distinguished from list freshness',
    true,
    'list GET intercepted after a real 204',
  );
  await pageA.screenshot({ path: path.join(OUT, '06-revoke-list-failed.png') });

  await pageA.setRequestInterception(false);
  pageA.off('request', intercept);

  const nonAuth = [...requestsA, ...requestsB].filter((entry) => !entry.includes('/api/auth/'));
  check('GENERAL-API', 'No unauthorized legacy /api requests', nonAuth.length === 0, nonAuth.join(', '));
  check('GENERAL-CONSOLE', 'No uncaught page errors', pageErrors.length === 0, pageErrors.join(' | '));
} finally {
  await browser.close();
  const summary = {
    base: BASE,
    deployedAt: new Date().toISOString(),
    results,
    requestsA,
    requestsB,
  };
  fs.writeFileSync(path.join(OUT, 'results.json'), JSON.stringify(summary, null, 2));
  const failed = results.filter((entry) => !entry.ok);
  console.log(`\n${results.length - failed.length}/${results.length} checks passed`);
  if (failed.length > 0) process.exitCode = 1;
}
