// Read-only UI crawl. Controls are explicitly allowlisted, never selected by a stale index.
// Usage: node scripts/ui-crawl.mjs (requires a built UI and Playwright Chromium).
import { chromium } from '@playwright/test';
import { startFixture, stopFixture } from './ui-fixture.mjs';
import { navigateUI } from './ui-navigation.mjs';
const token = crypto.randomUUID();
const problems = [], log = [];
let child, browser, current = 'Sign in';
const pages = ['Overview', 'Models', 'Chains', 'Providers', 'Relays', 'Routing', 'WARP', 'Surfshark', 'Playground', 'Requests', 'Proxies', 'Settings'];
const safeButtons = new Set(['Create API key', 'New chain', 'Preview routing']);
const safeTabs = new Set(['List', 'Map', 'Model-ready', 'Failed', 'All', 'Server IP address', 'My domain', 'Own certificate']);
const tabName = label => new RegExp('^' + label + '(?:\\s+\\d[\\d,]*)?$');
const identity = loc => loc.evaluate(e => JSON.stringify([e.tagName, e.getAttribute('role'), e.getAttribute('aria-label'), e.textContent?.replace(/\s+/g, ' ').trim(), e.getAttribute('type')]));
async function exerciseControl(page, loc, control) {
  const alerts = new Set(await page.locator('[role=alert]:visible').allTextContents());
  await loc.click();
  let close;
  if (control.role === 'tab') {
    await loc.evaluate(e => { if (e.getAttribute('aria-selected') !== 'true') throw new Error('Tab was not selected'); });
  } else if (control.label === 'Create API key') {
    const keys = page.getByRole('dialog',{name:'Create an API key',exact:true});
    await keys.getByRole('button', { name: 'Create key', exact: true }).waitFor();
    close = async () => { await keys.getByRole('button', { name: 'Cancel', exact: true }).click(); await keys.waitFor({state:'hidden'}); };
  } else {
    const dialog = page.getByRole('dialog', { name: control.label, exact: true });
    await dialog.waitFor();
    if (control.label === 'Preview routing') await dialog.locator('.preview-result').waitFor();
    close = async () => { await page.keyboard.press('Escape'); await dialog.waitFor({ state: 'hidden' }); };
  }
  const errors = (await page.locator('[role=alert]:visible').allTextContents()).filter(error => !alerts.has(error));
  if (close) await close();
  return errors;
}
try {
  const fixture = await startFixture(token);
  child = fixture.child;
  const port = fixture.port;

  const base = `http://127.0.0.1:${port}`;
  browser = await chromium.launch({ headless: true });
  const context = await browser.newContext({ viewport: { width: 1360, height: 900 }, serviceWorkers: 'block' });
  // Defense in depth: even an accidentally allowlisted button cannot issue a
  // certificate, deploy, scan public proxies, or submit another mutating action.
  await context.route('**/*', async route => {
    const req = route.request(), url = new URL(req.url());
    if (url.origin !== base || (url.pathname.startsWith('/admin/surfshark/') && (req.method() !== 'GET' || url.pathname !== '/admin/surfshark/status')) || (!['GET', 'HEAD'].includes(req.method()) && !['/admin/login', '/admin/session', '/admin/route-preview'].includes(url.pathname))) {
      problems.push(`[${current}] blocked unsafe request: ${req.method()} ${url.pathname}`);
      return route.abort('blockedbyclient');
    }
    return route.continue();
  });
  const page = await context.newPage();
  page.on('pageerror', e => problems.push(`[${current}] PAGE ERROR: ${String(e).slice(0, 200)}`));
  page.on('console', m => { if (m.type() === 'error' && !/Failed to load resource/.test(m.text())) problems.push(`[${current}] console error: ${m.text().slice(0, 200)}`); });
  page.on('response', r => { if (r.status() >= 400 && !/favicon/.test(r.url())) problems.push(`[${current}] ${r.status()} ${r.request().method()} ${r.url().replace(base, '')}`); });
  await page.goto(base);
  await page.getByLabel('Password', { exact: true }).fill(token);
  await page.getByRole('button', { name: 'Sign in', exact: true }).click();
  await page.getByRole('heading', { name: 'Overview', exact: true }).waitFor();
  for (const name of pages) {
    current = name;
    await navigateUI(page, name);
    // WARP has opened Routing. Wait for loaded status, but exercise no Surfshark controls.
    if (name === 'Surfshark') {
      await page.locator('.surfshark-panel').getByRole('heading', { name: 'Surfshark', exact: true, level: 2 }).waitFor();
      log.push(`${name}: passive status visit`);
      continue;
    }
    const controls = [];
    for (const label of safeButtons) {
      const loc = page.locator('main').getByRole('button', { name: label, exact: true });
      if (await loc.count() === 1 && await loc.isVisible()) controls.push({ role: 'button', label, identity: await identity(loc) });
    }
    for (const label of safeTabs) {
      const loc = page.locator('main').getByRole('tab', { name: tabName(label) });
      if (await loc.count() === 1 && await loc.isVisible()) controls.push({ role: 'tab', label, identity: await identity(loc) });
    }
    let clicked = 0;
    for (const control of controls) {
      const loc = page.locator('main').getByRole(control.role, { name: control.role === 'tab' ? tabName(control.label) : control.label, exact: control.role !== 'tab' });
      // Re-resolve by semantic identity after each prior action. A changed or
      // ambiguous control is a failure, not a reason to click its replacement.
      if (await loc.count() !== 1 || !await loc.isVisible() || await identity(loc) !== control.identity) {
        problems.push(`[${name}] control changed: ${control.role} ${control.label}`); continue;
      }
      if (!await loc.isEnabled()) continue;
      for (const error of await exerciseControl(page, loc, control)) problems.push(`[${name}] ${control.label}: ${error}`);
      clicked++;
    }
    log.push(`${name}: ${clicked} allowlisted controls exercised`);
  }
} catch (error) { problems.push(`[${current}] ${error.stack || error}`); }
finally {
  try { await browser?.close(); } catch (error) { problems.push(`browser cleanup: ${error}`); }
  await stopFixture(child);
}
console.log(log.join('\n'));
console.log(problems.length ? `\nPROBLEMS (${problems.length}):\n${[...new Set(problems)].join('\n')}` : '\nno problems found');
process.exitCode = problems.length ? 1 : 0;
