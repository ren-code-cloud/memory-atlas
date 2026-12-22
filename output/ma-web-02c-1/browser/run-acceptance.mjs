// MA-WEB-02C-1 actual browser acceptance. Isolated synthetic deployment.
// Runs against the temporary acceptance Vite config on port 9005.
import fs from 'node:fs';
import path from 'node:path';
import puppeteer from 'puppeteer-core';

const CHROME = 'C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe';
const BASE = 'http://localhost:9005';
const OUT = 'output/ma-web-02c-1/browser';
const EMAIL = 'web-synthetic@example.test';
const PASSWORD = 'Synthetic-Web-Passphrase-1';
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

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
const page = await browser.newPage();
await page.setViewport({ width: 1440, height: 900 });

const apiRequests = [];
page.on('request', (request) => {
  const url = new URL(request.url());
  if (url.pathname.startsWith('/api/')) {
    apiRequests.push(`${request.method()} ${url.pathname}`);
  }
});
const pageErrors = [];
page.on('pageerror', (error) => pageErrors.push(String(error)));

let mode = 'none';
const intercept = (request) => {
  const url = request.url();
  if (mode === 'abort-me' && url.includes('/api/auth/me')) return request.abort();
  if (mode === 'fail-logout' && url.includes('/api/auth/logout')) {
    return request.respond({
      status: 503,
      contentType: 'application/json',
      body: JSON.stringify({ error: 'temporarily_unavailable' }),
    });
  }
  if (mode === 'rate-limit' && url.includes('/api/auth/login')) {
    return request.respond({
      status: 429,
      headers: { 'Retry-After': '2' },
      contentType: 'application/json',
      body: JSON.stringify({ error: 'rate_limited' }),
    });
  }
  return request.continue();
};

const text = () => page.evaluate(() => document.body.innerText);
const waitText = (needle, timeout = 15000) =>
  page.waitForFunction(
    (value) => document.body.innerText.includes(value),
    { timeout },
    needle,
  );

/**
 * Submits the login form until the dashboard appears. A real rate-limit
 * response is waited out honestly through its countdown, never bypassed.
 */
async function submitLoginEventually() {
  for (let attempt = 0; attempt < 4; attempt += 1) {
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
    const body = await text();
    if (body.includes('Cannot reach')) throw new Error('auth outage during login');
    await page.waitForFunction(
      () => {
        const button = document.querySelector('button[type=submit]');
        return button !== null && button.disabled === false;
      },
      { timeout: 25000 },
    );
  }
  throw new Error('login never reached the application shell');
}

try {
  // -- 1. Login screen and incorrect credentials --------------------------
  await page.goto(`${BASE}/`, { waitUntil: 'domcontentloaded' });
  await page.waitForSelector('form');
  const title = await page.$eval('h1', (element) => element.textContent);
  check('01a', 'Login screen renders', title === 'Sign in');
  await page.screenshot({ path: path.join(OUT, '01-login.png') });

  await page.type('input[name=email]', EMAIL);
  await page.type('input[name=password]', 'definitely-wrong');
  await page.click('button[type=submit]');
  await page.waitForSelector('[role=alert]');
  const wrong = await page.$eval('[role=alert]', (element) => element.textContent);
  check('01b', 'Incorrect credentials show an honest error', /incorrect/i.test(wrong ?? ''), wrong ?? '');

  // -- 2. Successful login reaches the new dashboard ----------------------
  await page.focus('#login-password');
  await page.keyboard.down('Control');
  await page.keyboard.press('A');
  await page.keyboard.up('Control');
  await page.type('#login-password', PASSWORD);
  await submitLoginEventually();
  check('02', 'Successful login reaches the dashboard', true);
  await page.screenshot({ path: path.join(OUT, '02-dashboard-dark.png') });

  // -- 5. Theme switching ------------------------------------------------
  const themeBefore = await page.evaluate(() => document.documentElement.dataset.theme);
  await page.click('button[aria-label="Switch to light theme"]');
  await page.waitForFunction(() => document.documentElement.dataset.theme === 'light');
  check('05', 'Theme switching works', themeBefore === 'dark');
  await page.screenshot({ path: path.join(OUT, '03-dashboard-light.png') });

  // -- 4. Account renders actual identity data ---------------------------
  await page.click('a[href="#/account"]');
  await page.waitForFunction(() => document.querySelector('h2')?.textContent === 'Your account');
  const me = await page.evaluate(() =>
    fetch('/api/auth/me', { credentials: 'same-origin' }).then((response) => response.json()),
  );
  const accountRows = await page.evaluate(() =>
    Array.from(document.querySelectorAll('dl > div')).map((row) => row.innerText),
  );
  const joined = accountRows.join('\n');
  check('04a', 'Account shows the real audience', joined.includes(me.audience), me.audience);
  await page.click('button::-p-text(Show full principal identifier)');
  await page.click('button::-p-text(Show full session identifier)');
  const revealed = await page.evaluate(() =>
    Array.from(document.querySelectorAll('code')).map((element) => element.textContent),
  );
  check('04b', 'Account reveals the actual principal id', revealed.includes(me.principal_id));
  check('04c', 'Account reveals the actual session id', revealed.includes(me.session_id));
  await page.screenshot({ path: path.join(OUT, '04-account.png') });

  // -- 3. Refresh restores the authenticated shell -----------------------
  await page.reload({ waitUntil: 'domcontentloaded' });
  await page.waitForSelector('#app-sidebar');
  await waitText('Your account');
  check('03', 'Refresh restores the authenticated shell', true);

  // -- 6. Disabled destinations make no legacy requests -----------------
  const requestsBefore = apiRequests.length;
  await page.click('button[aria-disabled="true"]');
  await sleep(400);
  check('06', 'Unavailable destination makes no request', apiRequests.length === requestsBefore);

  // -- 7. Mobile navigation and 360px layout ----------------------------
  await page.click('button[aria-label="Switch to dark theme"]');
  await page.setViewport({ width: 390, height: 844 });
  await page.reload({ waitUntil: 'domcontentloaded' });
  await page.waitForSelector('button[aria-label="Open navigation"]');
  await page.click('button[aria-label="Open navigation"]');
  await page.waitForFunction(() => document.getElementById('app-sidebar')?.dataset.open === 'true');
  const focusedOnOpen = await page.evaluate(() => document.activeElement?.getAttribute('aria-label'));
  check('07a', 'Mobile drawer opens with focus inside', focusedOnOpen === 'Close navigation');
  await page.screenshot({ path: path.join(OUT, '05-mobile-nav.png') });
  await page.keyboard.press('Escape');
  await page.waitForFunction(() => document.getElementById('app-sidebar')?.dataset.open === 'false');
  const focusedOnClose = await page.evaluate(() => document.activeElement?.getAttribute('aria-label'));
  check('07b', 'Escape closes the drawer and returns focus', focusedOnClose === 'Open navigation');
  await page.screenshot({ path: path.join(OUT, '06-mobile-dashboard.png') });

  await page.setViewport({ width: 360, height: 800 });
  await page.reload({ waitUntil: 'domcontentloaded' });
  await page.waitForSelector('#app-sidebar');
  const overflow = await page.evaluate(
    () => document.documentElement.scrollWidth > document.documentElement.clientWidth,
  );
  check('07c', 'No horizontal overflow at 360px', overflow === false);

  // -- 10a. Simulated /me outage and recovery ----------------------------
  await page.setViewport({ width: 1440, height: 900 });
  await page.setRequestInterception(true);
  page.on('request', intercept);
  mode = 'abort-me';
  await page.reload({ waitUntil: 'domcontentloaded' });
  await waitText('Cannot reach Memory Atlas');
  check('10a', 'Outage screen replaces the shell', true);
  mode = 'none';
  await page.click('button::-p-text(Try again)');
  await page.waitForSelector('#app-sidebar');
  check('10b', '/me retry recovers the shell', true);

  // -- 10c. Failed logout conceals protected content --------------------
  mode = 'fail-logout';
  await page.click('button[aria-label="Sign out"]');
  await waitText('The server did not confirm sign out');
  const leaked = (await text()).includes('Welcome to Memory Atlas');
  check('10c', 'Failed logout conceals protected content', leaked === false);
  await page.screenshot({ path: path.join(OUT, '07-logout-unconfirmed.png') });
  mode = 'none';
  await page.click('button::-p-text(Retry sign out)');
  await waitText('Sign in');
  check('10d', 'Retry sign out reaches the login screen', true);
  await page.screenshot({ path: path.join(OUT, '08-signed-out.png') });

  // -- 9. Reload after logout stays unauthenticated ----------------------
  await page.reload({ waitUntil: 'domcontentloaded' });
  await page.waitForSelector('form');
  const afterLogout = await text();
  check(
    '09',
    'Reload after logout remains unauthenticated',
    afterLogout.includes('Sign in') && !afterLogout.includes('Welcome to Memory Atlas'),
  );

  // -- 11. Retry-After countdown and recovery ---------------------------
  mode = 'rate-limit';
  await page.type('input[name=email]', EMAIL);
  await page.type('input[name=password]', PASSWORD);
  await page.click('button[type=submit]');
  await waitText('You can try again in');
  const blocked = await page.$eval('button[type=submit]', (button) => button.disabled);
  check('11a', 'Retry-After blocks submission', blocked === true);
  await page.waitForFunction(
    () => document.querySelector('button[type=submit]')?.disabled === false,
    { timeout: 8000 },
  );
  check('11b', 'Retry-After countdown recovers', true);
  mode = 'none';
  await page.click('button[type=submit]');
  await page.waitForSelector('#app-sidebar');
  check('11c', 'Login succeeds after the delay', true);

  // -- 12. No unauthorized non-auth /api requests ----------------------
  const nonAuth = apiRequests.filter((entry) => !entry.includes('/api/auth/'));
  check('12', 'No unauthorized non-auth /api requests', nonAuth.length === 0, nonAuth.join(', '));

  check('console', 'No uncaught page errors', pageErrors.length === 0, pageErrors.join(' | '));
} finally {
  await browser.close();
  const summary = {
    base: BASE,
    deployedAt: new Date().toISOString(),
    results,
    apiRequests,
  };
  fs.writeFileSync(path.join(OUT, 'results.json'), JSON.stringify(summary, null, 2));
  const failed = results.filter((entry) => !entry.ok);
  console.log(`\n${results.length - failed.length}/${results.length} checks passed`);
  if (failed.length > 0) process.exitCode = 1;
}
