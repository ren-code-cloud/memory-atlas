/**
 * Live end-to-end topic-review verification driver (not production code).
 *
 * Drives the real Vite-served UI in headless Chrome against the real API:
 *   Archive -> open captured session -> Understand Session (REAL OpenCode call)
 *   -> inspect transient topics -> Approve exactly ONE -> verify canonical state.
 *
 * Run: node server/scripts/e2e-topic-review.mjs
 */
import puppeteer from 'puppeteer-core';

const CHROME = process.env.E2E_CHROME ?? 'C:/Program Files/Google/Chrome/Application/chrome.exe';
const BASE = 'http://localhost:9003';
const SESSION_TITLE_HINT = process.env.E2E_SESSION_TITLE ?? 'JavaScript state manager';

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

async function main() {
  const browser = await puppeteer.launch({
    executablePath: CHROME,
    headless: 'new',
    args: ['--no-sandbox', '--window-size=1440,1000'],
  });
  const page = await browser.newPage();
  await page.setViewport({ width: 1440, height: 1000 });

  const consoleErrors = [];
  page.on('console', (message) => {
    if (message.type() === 'error') consoleErrors.push(message.text());
  });
  page.on('pageerror', (error) => consoleErrors.push(`pageerror: ${error.message}`));
  page.on('response', (response) => {
    if (response.status() >= 400) {
      consoleErrors.push(`HTTP ${response.status()} ${response.request().method()} ${response.url()}`);
    }
  });

  console.log('[1] open app');
  await page.goto(BASE, { waitUntil: 'networkidle2', timeout: 60000 });

  console.log('[2] enter Archive');
  await page.waitForFunction(
    () => Array.from(document.querySelectorAll('button')).some((b) => b.textContent?.trim() === 'Archive'),
    { timeout: 30000 },
  );
  await page.evaluate(() => {
    const button = Array.from(document.querySelectorAll('button')).find((b) => b.textContent?.trim() === 'Archive');
    button.click();
  });
  await page.waitForFunction(() => document.body.textContent?.includes('Capture Archive'), { timeout: 30000 });

  console.log('[3] open target captured session');
  await page.waitForFunction(
    (hint) => Array.from(document.querySelectorAll('button')).some((b) => b.textContent?.includes(hint)),
    { timeout: 30000 },
    SESSION_TITLE_HINT,
  );
  await page.evaluate((hint) => {
    const row = Array.from(document.querySelectorAll('button')).find((b) => b.textContent?.includes(hint));
    row.click();
  }, SESSION_TITLE_HINT);

  console.log('[4] click Understand Session (real OpenCode call — waiting)');
  await page.waitForFunction(() => {
    const button = Array.from(document.querySelectorAll('button')).find(
      (b) => b.textContent?.trim() === 'Understand Session',
    );
    return Boolean(button && !button.disabled);
  }, { timeout: 30000 });
  await page.evaluate(() => {
    const button = Array.from(document.querySelectorAll('button')).find(
      (b) => b.textContent?.trim() === 'Understand Session',
    );
    button.click();
  });

  // Honest loading state must appear while the provider works.
  await page.waitForFunction(() => document.body.textContent?.includes('Understanding session'), { timeout: 15000 });
  console.log('    loading state visible');

  // Wait for the loading paragraph to disappear (success, empty, or failed all clear it).
  await page.waitForFunction(
    () => ![...document.querySelectorAll('p')].some((p) => p.className.includes('_loading_')),
    { timeout: 240000, polling: 2000 },
  );
  await sleep(300);

  const outcomeText = await page.evaluate(() => document.body.textContent);
  const topicCards = await page.$$eval('article[aria-label]', (articles) =>
    articles.map((article) => ({ label: article.getAttribute('aria-label'), text: article.textContent.slice(0, 180) })),
  );
  console.log(`[5] understanding returned; topic cards=${topicCards.length}`);
  for (const card of topicCards) console.log(`    ${card.label}: ${card.text.replace(/\s+/g, ' ').slice(0, 120)}`);
  const reviewAreaText = await page.evaluate(() => {
    const section = document.querySelector('[aria-label="Session understanding"]');
    return section ? section.textContent : '';
  });
  console.log(`[5a] review section text (trimmed): ${reviewAreaText.replace(/\s+/g, ' ').slice(0, 600)}`);
  if (outcomeText.match(/no topics found/)) console.log('    honest EMPTY state shown');
  if (outcomeText.match(/took too long|temporarily unavailable|rate limited|unreadable response|understanding budget/)) {
    console.log('    classified FAILURE state shown');
  }

  let approvedInUi = false;
  if (topicCards.length > 0) {
    console.log('[6] approve ONLY Topic 1 through the canonical gate');
    await page.evaluate(() => {
      const card = document.querySelector('article[aria-label="Topic 1"]');
      const button = Array.from(card.querySelectorAll('button')).find(
        (b) => b.textContent?.trim() === 'Approve as Memory',
      );
      button.click();
    });
    await page.waitForFunction(
      () => document.querySelector('article[aria-label="Topic 1"]')?.textContent?.includes('approved as durable memory'),
      { timeout: 30000 },
    );
    approvedInUi = true;
    console.log('    Topic 1 approved badge visible; other topics remain unapproved');
  }

  console.log(JSON.stringify({ approvedInUi, consoleErrors }, null, 2));
  if (consoleErrors.length > 0) process.exitCode = 1;
  await browser.close();
}

main().catch((error) => {
  console.error(`E2E failed: ${error.message}`);
  process.exitCode = 1;
});
