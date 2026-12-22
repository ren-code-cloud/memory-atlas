import puppeteer from 'puppeteer-core';
import { writeFileSync } from 'node:fs';

const BASE = 'http://localhost:9003';
const EMAIL = 'browser@example.test';
const PASSWORD = 'syntheticPassphrase123';

const browser = await puppeteer.launch({
  executablePath: 'C:/Program Files/Google/Chrome/Application/chrome.exe',
  headless: true,
  args: ['--no-sandbox', '--disable-dev-shm-usage'],
});

try {
  const page = await browser.newPage();
  await page.setViewport({ width: 1280, height: 800 });
  const apiCalls = [];
  page.on('request', (request) => {
    const url = new URL(request.url());
    if (url.pathname.startsWith('/api/')) apiCalls.push(`${request.method()} ${url.pathname}`);
  });

  await page.goto(BASE, { waitUntil: 'domcontentloaded' });
  await page.waitForSelector('input[name=email]', { timeout: 20000 });
  const loginScreen = await page.evaluate(() => document.body.innerText);
  await page.screenshot({ path: 'tmp/browser-login.png' });

  await page.type('input[name=email]', EMAIL);
  await page.type('input[name=password]', PASSWORD);
  await Promise.all([
    page.waitForFunction(() => document.body.innerText.includes('Welcome back.'), { timeout: 20000 }),
    page.click('button[type=submit]'),
  ]);
  const landing = await page.evaluate(() => document.body.innerText);
  await page.screenshot({ path: 'tmp/browser-landing.png' });

  const meStatus = await page.evaluate(
    async () => (await fetch('/api/auth/me', { credentials: 'same-origin' })).status,
  );

  await page.reload({ waitUntil: 'domcontentloaded' });
  await page.waitForFunction(() => document.body.innerText.includes('Welcome back.'), { timeout: 20000 });
  const restoredAfterReload = await page.evaluate(() => document.body.innerText.includes('Welcome back.'));

  await Promise.all([
    page.waitForFunction(() => document.body.innerText.includes('Sign in'), { timeout: 20000 }),
    page.evaluate(() => {
      const button = [...document.querySelectorAll('button')].find((entry) =>
        entry.textContent?.includes('Sign out'),
      );
      if (!button) throw new Error('sign out button missing');
      button.click();
    }),
  ]);
  const signedOut = await page.evaluate(() => document.body.innerText);
  await page.screenshot({ path: 'tmp/browser-signed-out.png' });

  const legacyCalls = apiCalls.filter((call) => !call.includes('/api/auth/'));

  const evidence = {
    loginScreen,
    landing,
    signedOut,
    restoredAfterReload,
    meStatusAfterLogin: meStatus,
    apiCalls,
    legacyCalls,
  };
  writeFileSync('tmp/browser-evidence.json', JSON.stringify(evidence, null, 2));
  console.log(JSON.stringify(evidence, null, 2));
} finally {
  await browser.close();
}
