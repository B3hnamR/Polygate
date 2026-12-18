// Drives the real UI through the forms a person uses (provider, models, playground, routes, keys, settings, relays, proxies) against a throwaway
// gateway and a mock OpenAI-compatible server, and reports every step that fails. Usage: node scripts/ui-scenarios.mjs (after `bun run build:ui`)
import { chromium, expect } from '@playwright/test'; import { spawn } from 'node:child_process'; import { mkdtempSync, rmSync } from 'node:fs'; import os from 'node:os'; import path from 'node:path'; import http from 'node:http';
import { navigateUI } from './ui-navigation.mjs';
const state = mkdtempSync(path.join(os.tmpdir(), 'polygate-scen-')); const token = crypto.randomUUID();
let child, browser, mock; let failures = 0;
try {
mock = http.createServer((req, res) => { const chunks = []; req.on('data', d => chunks.push(d)); req.on('end', () => {
  if (req.url.endsWith('/models')) { res.setHeader('content-type', 'application/json'); return res.end(JSON.stringify({ data: [{ id: 'mock-model', context_length: 8000 }, { id: 'second-model', context_length: 8000 }] })); }
  const body = JSON.parse(Buffer.concat(chunks).toString() || '{}'); res.setHeader('content-type', body.stream ? 'text/event-stream' : 'application/json');
  if (body.stream) { res.write('data: ' + JSON.stringify({ id: 'x', choices: [{ index: 0, delta: { role: 'assistant', content: 'mock says hi' } }] }) + '\n\n'); res.write('data: ' + JSON.stringify({ id: 'x', choices: [{ index: 0, delta: {}, finish_reason: 'stop' }], usage: { prompt_tokens: 3, completion_tokens: 4 } }) + '\n\ndata: [DONE]\n\n'); return res.end(); }
  res.end(JSON.stringify({ id: 'x', choices: [{ index: 0, message: { role: 'assistant', content: 'mock says hi' }, finish_reason: 'stop' }], usage: { prompt_tokens: 3, completion_tokens: 4 } })); }); });
await new Promise(r => mock.listen(0, '127.0.0.1', r)); const mport = mock.address().port;
child = process.env.PG_V2==='1' ? spawn(path.resolve('native/target/debug/polygate-v2.exe'),['--fixture'],{env:{...process.env,V2_TEST_TOKEN:token},windowsHide:true,stdio:['pipe','pipe','inherit']}) : spawn(process.env.BUN_EXE || 'bun', ['--preload', './tests/setup.ts', 'backend/main.ts'], { env: { ...process.env, POLYGATE_HARNESS: '1', POLYGATE_STATE: state, POLYGATE_NO_DISCOVERY: '1', POLYGATE_ADMIN_TOKEN: token, POLYGATE_PORT: '0', POLYGATE_HOST: '127.0.0.1', POLYGATE_UI_DIST: path.resolve(process.env.POLYGATE_UI_DIST || 'dist') }, stdio: ['ignore', 'pipe', 'pipe'], windowsHide: true });
const port = await new Promise((resolve, reject) => { let b = ''; const timer = setTimeout(() => reject(new Error('Gateway startup timeout')), 30000); const fail = e => { clearTimeout(timer); reject(e); }; child.on('error', fail); child.on('exit', () => fail(new Error('Gateway exited before readiness'))); child.stdout.on('data', d => { b += d; const m = /"polygateReady":true,"port":(\d+)/.exec(b); if (m) { clearTimeout(timer); resolve(Number(m[1])); } }); });
browser = await chromium.launch(); const context = await browser.newContext({ viewport: { width: 1360, height: 1000 }, serviceWorkers: 'block' });
await context.route('**/*', route => { const request = route.request(); const u = new URL(request.url()); if (u.origin !== `http://127.0.0.1:${port}` || (u.pathname.startsWith('/admin/surfshark/') && (request.method() !== 'GET' || u.pathname !== '/admin/surfshark/status')) || (request.method() !== 'GET' && /\/admin\/(?:https\/(?:apply|renew)|relays\/(?:deploy|update|delete)|warp\/|proxies\/scan)/.test(u.pathname))) { failures++; return route.abort('blockedbyclient'); } return route.continue(); });
const page = await context.newPage();
page.setDefaultTimeout(9000);const results = []; const errs = [];
const expectedFailures = new Set();
page.on('pageerror', e => errs.push('PAGE ERROR ' + String(e).slice(0, 160))); page.on('response', r => { if (r.status() >= 400 && !expectedFailures.delete(`${r.status()} ${new URL(r.url()).pathname}`)) errs.push(`${r.status()} ${r.request().method()} ${r.url().replace(/^.*?:\d+/, '')}`); });
const step = async (name, fn) => { try { const note = await fn(); results.push(`ok    ${name}${note ? ' - ' + note : ''}`); } catch (e) { failures++; console.error(name,String(e.message||e).slice(0,480));results.push(`FAIL  ${name} - ${String(e.message || e).split('\n')[0].slice(0, 200)}`); await page.keyboard.press('Escape').catch(() => {}); } };
const expectRefusal = async (endpoint, status, pattern, act) => {
  const before = new Set(await page.locator('[role=alert]:visible, .toast.error:visible, [data-sonner-toast][data-type=error]:visible').allTextContents());
  expectedFailures.add(`${status} ${endpoint}`);
  const response = page.waitForResponse(r => new URL(r.url()).pathname === endpoint && r.request().method() === 'POST');
  await act(); const r = await response;
  if (r.status() !== status) throw new Error(`Expected ${status}, received ${r.status()}`);
  await page.waitForFunction(({ previous, source }) => [...document.querySelectorAll('[role=alert], .toast.error, [data-sonner-toast][data-type=error]')].some(e => e.getClientRects().length && !previous.includes(e.textContent) && new RegExp(source, 'i').test(e.textContent || '')), { previous: [...before], source: pattern.source });
};
const go = n => navigateUI(page, n);
const section = name => page.locator('section').filter({ has: page.getByRole('heading', { name, exact: typeof name === 'string' }) });
const text = () => page.evaluate(() => document.body.innerText);
await page.goto(`http://127.0.0.1:${port}`); await page.getByLabel('Password', { exact: true }).fill(token); await page.getByRole('button', { name: 'Sign in', exact: true }).click(); await page.getByRole('heading', { name: 'Overview', exact: true, level: 1 }).waitFor();
await step('wrong password is refused', async () => { await page.getByRole('button', { name: 'Sign out', exact: true }).click(); await page.getByLabel('Password', { exact: true }).fill('nope'); await expectRefusal('/admin/login', 401, /^Incorrect password$/, () => page.getByRole('button', { name: 'Sign in', exact: true }).click()); await page.getByRole('heading', { name: 'Sign in to Polygate', exact: true }).waitFor(); await page.getByLabel('Password', { exact: true }).fill(token); await page.getByRole('button', { name: 'Sign in', exact: true }).click(); await page.getByRole('heading', { name: 'Overview', exact: true }).waitFor(); });
await step('Sidebar groups, pinned actions and icon view persist',async()=>{
  const rail=page.locator('.gateway-rail');
  const button=name=>rail.getByRole('button',{name,exact:true});
  await button('Monitoring').click();
  await expect(button('Requests')).toBeHidden();
  await button('Collapse sidebar').click();
  await expect(button('Requests')).toBeVisible();
  await page.reload();
  await button('Expand sidebar').click();
  await expect(button('Monitoring')).toHaveAttribute('aria-expanded','false');
  await button('Monitoring').click();
  await page.setViewportSize({width:390,height:680});
  await button('Expand sidebar').click();
  await expect(button('Guide')).toBeInViewport();
  await expect(button('Settings')).toBeInViewport();
  await page.keyboard.press('Escape');
  await expect(button('Expand sidebar')).toBeFocused();
  await page.setViewportSize({width:1360,height:1000});
  await expect(button('Collapse sidebar')).toBeVisible();
});
await step('Shortcut help and persistent density',async()=>{
  await page.keyboard.press('Control+/');
  await page.getByRole('dialog',{name:'Keyboard shortcuts'}).waitFor();
  await page.keyboard.press('Escape');
  await go('Settings');
  const density=page.getByRole('radiogroup',{name:'Layout density'});
  await density.getByRole('radio',{name:'Dense',exact:true}).click();
  await page.reload();
  await expect(density.getByRole('radio',{name:'Dense',exact:true})).toHaveAttribute('aria-checked','true');
  await expect(page.locator('html')).toHaveAttribute('data-density','dense');
  await density.getByRole('radio',{name:'Comfortable'}).click();
  await go('Overview');
});
await step('setup, disabled Playground, search and page restore', async () => {
  await page.getByRole('button',{name:'Browse providers',exact:true}).click();
  await go('Playground');
  await page.getByRole('button',{name:'Enable a provider'}).click();
  await page.getByRole('heading',{name:'Providers',level:1}).waitFor();
  await page.evaluate(()=>window.scrollTo(0,500));
  await page.keyboard.press('Control+k');
  const search=page.getByRole('combobox',{name:'Search pages, settings and actions'});
  await search.fill('appearance');await search.press('Enter');
  await page.locator('[data-set="Appearance"] summary').waitFor();
  await page.getByRole('button',{name:'Collapse all'}).click();
  await page.getByLabel('Search settings').fill('webhook');
  await expect(page.locator('[data-set="Alerts"]')).toBeVisible();
  await expect(page.locator('[data-set="Appearance"]')).toBeHidden();
  await go('Providers');
  await expect.poll(()=>page.evaluate(()=>scrollY)).toBe(0);
  await page.reload();
  await page.getByRole('heading',{name:'Providers',level:1}).waitFor();
});
await step('add an OpenAI-compatible provider', async () => { await go('Providers'); await page.getByRole('button', { name: 'Add provider' }).click(); await page.locator('input[placeholder="My compatible endpoint"]').fill('Mock'); await page.locator('input[type=url]').fill(`http://127.0.0.1:${mport}/v1`); await page.getByRole('dialog').getByRole('button',{name:'Add provider'}).click(); await page.waitForTimeout(900); if (!/Mock/.test(await text())) throw new Error('provider not listed'); });
await step('Models: refresh catalog lists the mock model', async () => { await go('Models'); await page.getByRole('button', { name: 'Refresh catalog' }).click(); await page.waitForTimeout(2500); if (!/mock-model/.test(await text())) throw new Error('mock-model missing; page: ' + (await text()).slice(0, 160).replace(/\n/g, ' | ')); });
await step('Models: Check marks it available', async () => { const row = page.locator('tr', { hasText: 'mock-model' }); await row.getByRole('button', { name: 'Check' }).click(); await page.waitForTimeout(3000); if (!/Available/i.test(await row.innerText())) throw new Error('row: ' + (await row.innerText()).replace(/\n/g, ' | ')); });
await step('Favorites survive navigation',async()=>{
  await page.getByRole('button',{name:/^Favorite .*mock-model/}).click();
  await go('Providers');
  await page.getByLabel('Search providers').fill('Mock');
  await page.getByLabel('Enabled only').check();
  await expect(page.locator('.provider-row')).toHaveCount(1);
  await go('Models');
  await expect(page.getByRole('button',{name:/^Favorite .*mock-model/})).toHaveAttribute('aria-pressed','true');
});
await step('Wizard tests a mock model and completes client setup',async()=>{
  await go('Overview');
  const setup=page.getByRole('region',{name:'First steps'});
  await setup.getByRole('button',{name:'Send test',exact:true}).click();
  await setup.getByRole('button',{name:'Copy model ID'}).waitFor();
  await setup.getByRole('button',{name:'I connected my client'}).click();
  await expect(setup).toHaveCount(0);
  await page.getByRole('button',{name:'Client configuration',exact:true}).click();
  const client=page.getByRole('dialog',{name:'Connect your client'});
  await expect(client.locator('pre')).toContainText('••••');
  for (const [tab,text] of [['OpenCode','modelID'],['Codex','wire_api'],['Cursor / OpenAI','baseURL'],['cURL','chat/completions']]){
    await client.getByRole('button',{name:tab,exact:true}).click();
    await expect(client.locator('pre')).toContainText(text);
    await expect(client.locator('pre')).toContainText('••••');
  }
  await client.getByRole('button',{name:'Test connection'}).click();
  await expect(client.getByRole('status')).toContainText('Gateway accepted');
  await page.keyboard.press('Escape');
  await expect(page.getByRole('group',{name:'Hourly activity'}).getByRole('button')).toHaveCount(24);
});
await step('Playground: a request returns the answer', async () => { await go('Playground'); const box = page.locator('textarea[placeholder^="Ask your model"]'); await box.fill('hello'); await page.locator('main').getByRole('button', { name: 'Send', exact: true }).click(); await page.getByText('mock says hi', { exact: true }).waitFor(); });
await step('Playground settings, saved prompts and equal comparison panes',async()=>{
  const pg=page.locator('.pg');
  const button=name=>pg.getByRole('button',{name,exact:true});
  await button('New chat').click();
  await button('Settings').click();
  const dialog=page.getByRole('dialog',{name:'Playground settings'});
  await dialog.getByLabel('Temperature').fill('0.4');
  await dialog.getByRole('button',{name:'Done'}).click();
  await button('Hello prompt').click();
  await button('Save this prompt').click();
  await page.getByRole('dialog',{name:'Save prompt'}).getByRole('button',{name:'Save prompt'}).click();
  await expect(pg.getByLabel('Saved prompts')).toBeVisible();
  await button('Compare').click();
  for(const [name,id] of [['Model','mock/mock-model'],['Second model','mock/second-model']]){
    await pg.getByRole('combobox',{name,exact:true}).click();
    await page.getByRole('option',{name:id,exact:true}).click();
  }
  const panes=pg.locator('.pg-pane');
  await expect(panes).toHaveCount(2);
  const widths=await panes.evaluateAll(items=>items.map(item=>item.clientWidth));
  if(Math.abs(widths[0]-widths[1])>1)throw new Error('Unequal comparison widths');
  await pg.locator('textarea').press('Control+Enter');
  await expect(pg.getByText('mock says hi',{exact:true})).toHaveCount(2);
  await button('New chat').click();
  await button('Compare').click();
  await expect(panes).toHaveCount(1);
});
await step('Offline recovery preserves drafts and never resends a model request',async()=>{
  const draft=page.locator('textarea[placeholder^="Ask your model"]');
  await draft.fill('unsent message');
  let posts=0;
  const count=req=>{if(req.method()==='POST'&&new URL(req.url()).pathname.includes('/v1/'))posts++;};
  page.on('request',count);
  try{
    await context.setOffline(true);
    await expect(page.locator('.connection-status')).toContainText('Network offline');
    const recovered=page.waitForResponse(r=>new URL(r.url()).pathname==='/admin/state'&&r.ok());
    await context.setOffline(false);
    await recovered;
    await expect(page.locator('.connection-status')).toHaveCount(0);
    const unavailable=r=>r.abort('failed');
    await page.route('**/admin/state',unavailable);
    try{
      await page.evaluate(()=>window.dispatchEvent(new Event('online')));
      await expect(page.locator('.connection-status')).toContainText('Reconnecting',{timeout:8000});
    }finally{await page.unroute('**/admin/state',unavailable);}
    await expect(page.locator('.connection-status')).toHaveCount(0,{timeout:10000});
    await expect(draft).toHaveValue('unsent message');
    if(posts)throw new Error('Replayed an unsent message');
  }finally{await context.setOffline(false);page.off('request',count);}
});
await step('Performance timeline and provider history after the mock request',async()=>{
  await go('Overview');
  const chart=page.getByRole('region',{name:'Live performance'});
  await expect(chart.locator('.trend-bars>div')).toHaveCount(60);
  await expect(page.locator('.uptime-hours').first().locator('i')).toHaveCount(24);
  const slider=chart.getByRole('slider');
  await slider.press('Home');
  await expect(slider).toHaveValue('0');
  await chart.getByRole('button',{name:'Latest'}).click();
  await expect(slider).toHaveValue('29');
});
await step('Chains: new chain dialog opens without saving', async () => { await go('Chains'); await page.getByRole('button', { name: 'New chain', exact: true }).click(); const dialog = page.getByRole('dialog', { name: 'New chain', exact: true }); await dialog.waitFor(); await page.keyboard.press('Escape'); await dialog.waitFor({ state: 'hidden' }); });
await step('WARP: status is on its own page', async () => { await go('WARP'); await page.getByRole('heading', { name: 'Cloudflare WARP', exact: true }).waitFor(); });
// WARP opens Routing; this visit only reads local status, without keys or server-list updates.
await step('Surfshark: passive status is on its own page', async () => { await go('Surfshark'); await page.locator('.surfshark-panel').getByRole('heading', { name: 'Surfshark', exact: true, level: 2 }).waitFor(); });
await step('Requests page lists that request', async () => { await go('Requests'); await page.waitForTimeout(800); if (!/mock/.test(await text())) throw new Error((await text()).slice(0, 200).replace(/\n/g, ' | ')); });
await step('Routing: add a proxy route, disable and enable it, delete it', async () => { await go('Routing'); await page.getByRole('tab', { name: 'List', exact: true }).click(); await page.getByRole('button', { name: 'Add route', exact: true }).click(); await page.locator('input[placeholder="My network route"]').fill('Dead proxy'); await page.getByLabel(/^Endpoint URL/).fill('http://127.0.0.1:9'); await page.getByRole('button', { name: 'Save route', exact: true }).click(); const row = page.locator('.route-ticket', { has: page.getByText('Dead proxy', { exact: true }) }); await row.waitFor(); await row.getByRole('button',{name:'Disable',exact:true}).click(); await row.getByRole('button',{name:'Enable',exact:true}).click(); await row.getByRole('button',{name:'Disable',exact:true}).waitFor(); await row.getByRole('button', { name: /Delete|Remove/ }).click(); const confirm = page.getByRole('dialog'); await confirm.waitFor(); await confirm.getByRole('button', { name: /Delete|Remove/ }).click(); await row.waitFor({ state: 'hidden' }); });
await step('Routing: Direct policy radio persists', async () => {
  await go('Routing'); await page.getByRole('tab', { name: 'List', exact: true }).click();
  await page.locator('.route-advanced > summary').click();
  const group = page.getByRole('radiogroup', { name: 'When to use your own address', exact: true });
  const label = await group.getByRole('radio', { checked: true }).evaluate(e => e.closest('label').querySelector('strong').textContent);
  if (!label) throw new Error('Direct policy has no selected radio');
  const last = group.getByRole('radio', { name: /^As the last resort\b/ });
  const target = await last.isChecked() ? group.getByRole('radio', { name: /^Only when it is the exit in use\b/ }) : last;
  const save = page.waitForResponse(r => new URL(r.url()).pathname === '/admin/settings' && r.request().method() === 'POST');
  await target.click(); if (!(await save).ok()) throw new Error('Direct policy save failed');
  await expect(target).toBeChecked();
  await go('Settings'); await go('Routing'); await page.locator('.route-advanced > summary').click();
  await expect(target).toBeChecked();
  const restore = page.waitForResponse(r => new URL(r.url()).pathname === (label === 'Never' ? '/admin/routes/toggle' : '/admin/settings') && r.request().method() === 'POST');
  const original = group.getByRole('radio', { name: new RegExp('^' + label.replace(/[.*+?^${}()|[\]\\]/g, '\\$&') + '\\b') });
  await original.click();
  if (!(await restore).ok()) throw new Error('Direct policy restore failed');
  await expect(original).toBeChecked();
});
await step('Settings: save limits', async () => { await go('Settings'); await section(/^Gateway limits\b/).getByRole('button', { name: 'Save settings', exact: true }).click(); await page.getByText('Gateway settings saved', { exact: true }).waitFor(); });
await step('Settings: create a key', async () => { const keys = section('Client API keys'); await keys.getByRole('button', { name: 'Create API key', exact: true }).click(); await page.getByPlaceholder('Coding client').fill('scen key'); await page.getByRole('dialog').getByRole('button', { name: 'Create key', exact: true }).click(); await page.getByRole('dialog').getByRole('button',{name:'Done'}).click(); await keys.getByText('scen key', { exact: true }).waitFor(); });
await step('Settings: wrong current password is refused', async () => { const security = section('Dashboard security'); await security.getByLabel('Current password', { exact: true }).fill('wrong'); await security.getByLabel(/^New password/).fill('Newpassword123!'); await security.getByLabel('Repeat new password', { exact: true }).fill('Newpassword123!'); await expectRefusal('/admin/password', 403, /Current password is incorrect/, () => security.getByRole('button', { name: 'Change password', exact: true }).click()); });
await step('Settings: webhook rejects a non-URL', async () => { const alerts = section(/^Alerts\b/); await alerts.getByLabel(/^Webhook URL/).fill('not a url'); await expectRefusal('/admin/notify/settings', 400, /^Enter a complete URL including its protocol$/, () => alerts.getByRole('button', { name: 'Save & send test', exact: true }).click()); });
await step('Relays: both dialogs open, Deploy needs a token, a bad plan check shows an error', async () => { await go('Relays'); for (const n of ['Vercel', 'Netlify']) { await page.getByRole('button', { name: new RegExp('Deploy ' + n) }).click(); const deploy = page.getByRole('button', { name: 'Deploy', exact: true }); if (await deploy.isEnabled()) throw new Error(n + ' Deploy enabled with no token'); await page.keyboard.press('Escape'); } await page.getByRole('button', { name: /Deploy Vercel/ }).click(); await page.locator('input[type=password]').fill('x'.repeat(12)); await expectRefusal('/admin/relays/inspect', 400, /Vercel refused the request \(HTTP 403/, () => page.getByRole('button', { name: 'Check my plan', exact: true }).click()); await page.keyboard.press('Escape'); });
await step('Proxies: a private-only list explains itself', async () => { await go('Proxies'); await page.getByRole('button', { name: 'My proxies and lists', exact: true }).click(); await page.getByLabel('Proxies or links to lists').fill('127.0.0.1:8080\n192.168.1.5:3128'); await page.getByRole('button', { name: 'Check these now', exact: true }).click(); await page.locator('.scan-strip').filter({ hasText: 'No proxy addresses were found.' }).waitFor(); });
await step('Proxies: tabs and filter respond', async () => { for (const tab of ['Model-ready', 'Failed', 'All']) { await page.getByRole('tab', { name: new RegExp(tab) }).click(); await page.waitForTimeout(200); } await page.locator('input[aria-label="Filter proxies"]').fill('1.2.3'); await page.waitForTimeout(500); });
await step('Pause and resume the gateway', async () => { await page.getByRole('button', { name: 'Pause gateway' }).click(); await page.waitForTimeout(700); if (!(await page.getByRole('button', { name: 'Resume gateway' }).count())) throw new Error('no Resume after Pause'); await page.getByRole('button', { name: 'Resume gateway' }).click(); await page.waitForTimeout(600); });
await step('Notifications group, filter and dismiss matching entries', async () => {
  const url = '**/admin/notifications';
  let items = ['warning','warning','info'].map((type,i) => ({
    type, id:String(i), title:type==='info'?'Ready':'Offline', message:'Example', time:Date.now(), read:i===2
  }));
  await page.route(url, route => route.fulfill({ json:{items, unread:items.filter(i=>!i.read).length} }));
  await page.route(url+'/dismiss', route => {
    const {ids} = route.request().postDataJSON();
    items = items.filter(item=>!ids.includes(item.id));
    return route.fulfill({json:{ok:true}});
  });
  const dialog = page.getByRole('dialog',{name:'Notifications',exact:true});
  try {
    await page.locator('.header-actions').getByRole('button',{name:/^Notifications/}).click();
    await dialog.getByText('Offline \u00d7 2',{exact:true}).waitFor();
    const filter = dialog.getByLabel('Filter notifications');
    await filter.selectOption('unread');
    await dialog.getByText('Ready',{exact:true}).waitFor({state:'hidden'});
    await dialog.getByRole('button',{name:'Dismiss Offline'}).click();
    await dialog.getByText('No matching notifications.').waitFor();
    await filter.selectOption('all');
    await dialog.getByText('Ready',{exact:true}).waitFor();
  } finally {
    await page.keyboard.press('Escape');
    await page.unroute(url);
    await page.unroute(url+'/dismiss');
  }
});
await step('Notifications menu opens and clears', async () => { await page.locator('.header-actions').getByRole('button', { name: /^Notifications(?:, \d+ unread)?$/ }).click(); const dialog = page.getByRole('dialog', { name: 'Notifications', exact: true }); await dialog.waitFor(); const cleared = page.waitForResponse(r => new URL(r.url()).pathname === '/admin/notifications/clear' && r.request().method() === 'POST'); await dialog.getByRole('button', { name: 'Clear', exact: true }).click(); if (!(await cleared).ok()) throw new Error('Notifications clear failed'); await dialog.getByText('No notifications yet.', { exact: false }).waitFor(); await page.keyboard.press('Escape'); await dialog.waitFor({ state: 'hidden' }); });
await step('Provider switcher, Freebuff panels, narrow drawer and return path',async()=>{
  await go('Providers');
  await page.locator('.provider-topbar').getByRole('button',{name:/Freebuff/}).click();
  for(const name of ['Accounts','Models & Protocol','Workspace','Device Worker','Tools & Extras']){
    await page.getByRole('navigation',{name:'Freebuff'}).getByRole('button',{name,exact:true}).click();
    await expect(page.getByRole('heading',{level:1,name,exact:true})).toBeVisible();
  }
  const switcher=page.getByRole('button',{name:'Switch provider',exact:true});
  await switcher.click();
  const choices=page.locator('.pool-picker-option');
  await expect(choices).toHaveCount(5);
  await expect(page.locator('.pool-picker-option[aria-current]')).toContainText('Freebuff');
  await page.keyboard.press('ArrowDown');
  await expect(choices.first()).toBeFocused();
  await page.keyboard.press('Escape');
  await expect(switcher).toBeFocused();
  await switcher.click();
  await expect(page.locator('.pool-picker-options')).toHaveJSProperty('scrollHeight',await page.locator('.pool-picker-options').evaluate(el=>el.clientHeight));
  await page.getByRole('button',{name:/^DeepAI,/}).click();
  const previous=page.viewportSize();
  try{
    await page.setViewportSize({width:480,height:800});
    await page.getByRole('button',{name:'Provider menu'}).click();
    await switcher.click();
    await page.keyboard.press('Escape');
    await expect(switcher).toBeVisible();
    await switcher.click();
    await page.getByRole('button',{name:/^Z.ai,/}).click();
    await page.getByRole('button',{name:'Provider menu'}).click();
    await page.getByRole('button',{name:'Back to Polygate'}).click();
  }finally{await page.setViewportSize(previous);}
  await expect(page.getByRole('heading',{name:'Providers',level:1})).toBeVisible();
});
await step('WorkBuddy shortcut, account pool, login, credit history and scheduling',async()=>{
  await page.locator('.provider-topbar').getByRole('button',{name:'WorkBuddy'}).click();
  const wb=page.locator('.wb-shell');
  const click=name=>wb.getByRole('button',{name,exact:true}).click();
  await click('Add account');
  await expect(wb.getByRole('link',{name:'Continue in browser'})).toHaveAttribute('href','https://www.codebuddy.ai/login');
  await expect(wb.getByText('45 / 100')).toBeVisible({timeout:8000});
  await click('Select accounts');
  await click('Select all');
  await click('Pause (1)');
  await expect(wb.getByText('1 updated.')).toBeVisible();
  await click('Done');
  await click('Resume');await click('Pause');await click('Resume');await click('Manage');
  await click('Credit history');await expect(wb.getByText('No credit changes recorded.',{exact:true})).toBeVisible();
  await click('Settings');await expect(wb.getByText('Weighted',{exact:true}).first()).toBeVisible();
  await click('Accounts');await expect(wb.getByText('No credit changes recorded.',{exact:true})).toBeVisible();
  await click('Back to Polygate');
  await expect(page.getByRole('heading',{name:'Providers',level:1})).toBeVisible();
});
await step('WorkBuddy direct connection, health, model selection, routing and Playground',async()=>{
  await go('Providers');
  await page.getByRole('button',{name:'Open WorkBuddy'}).click();
  const wb=page.locator('.wb-shell');
  await wb.getByRole('button',{name:'Models',exact:true}).click();
  await wb.getByRole('button',{name:'Load models'}).click();
  await expect(wb.getByText('1 / 1',{exact:true})).toBeVisible();
  await expect(wb.getByText('global:image')).toHaveCount(0);
  await expect(wb.getByRole('checkbox',{name:'global:premium'})).not.toBeChecked();
  await wb.getByRole('button',{name:'Enable and import'}).click();
  await expect(wb.getByRole('button',{name:'Playground'})).toHaveCount(1);
  await wb.getByRole('button',{name:'Routing'}).click();
  await page.getByRole('dialog',{name:'Routes for WorkBuddy'}).waitFor();
  await page.keyboard.press('Escape');
  const row=wb.getByRole('row').filter({hasText:'global:example'});
  await row.getByRole('button',{name:'Capacity'}).click();
  await expect(row.getByText('1 of 1 available')).toBeVisible();
  await row.getByRole('button',{name:'Playground'}).click();
  await expect(page.locator('.pg-models')).toContainText('workbuddy/global:example');
});
await step('QwenWork account generation panel: exit choice and validation',async()=>{
  await page.locator('.provider-topbar').getByRole('button',{name:'QwenWork'}).click();
  const qw=page.locator('.wb-shell');
  await qw.getByRole('button',{name:'Manual signup',exact:true}).click();
  await expect(qw.getByLabel('Batch count')).toBeVisible();
  await qw.getByRole('button',{name:'Pinned Proxy',exact:true}).click();
  await expect(qw.getByLabel('Pinned proxy',{exact:true})).toBeVisible();
  await expect(qw.getByRole('button',{name:/Start Manual Signup/})).toBeDisabled();
  await qw.getByRole('button',{name:'Accounts',exact:true}).click();
  await qw.getByRole('button',{name:'Back to Polygate'}).click();
});
await step('QwenWork direct sign-in, quota, scheduling, catalog, routing and Playground',async()=>{
  await page.locator('.provider-topbar').getByRole('button',{name:'QwenWork'}).click();
  const qw=page.locator('.wb-shell');
  const click=name=>qw.getByRole('button',{name,exact:true}).click();
  await click('Sign in with QwenWork');
  await expect(qw.getByRole('link',{name:'Open QwenWork Sign-in'})).toHaveAttribute('href',/^https:\/\/gateway\.qwenwork\.ai\/users\/sign-in/);
  await expect(qw.locator('.zai-card .quota-tile')).toContainText(/120\s*\/ 200/,{timeout:8000});
  await expect(qw.getByText('Example plan')).toBeVisible();
  await expect(qw.getByRole('button',{name:'Manual signup',exact:true})).toBeVisible();
  await click('Settings');
  await qw.getByLabel('Request interval (ms)').fill('750');
  await click('Accounts');await click('Settings');
  await expect(qw.getByLabel('Request interval (ms)')).toHaveValue('750');
  await expect(qw.getByText('Unsaved changes')).toBeVisible();
  await click('Discard');
  await expect(qw.getByLabel('Request interval (ms)')).not.toHaveValue('750');
  await qw.getByLabel('Request interval (ms)').fill('750');
  await click('Save settings');await expect(qw.getByText('Settings saved.',{exact:true})).toBeVisible();
  await click('Accounts');
  await click('Manage');await expect(qw.getByText('Last 30 days',{exact:true})).toBeVisible();await qw.getByRole('button',{name:/^Refresh quota for/}).click();await click('Check balance');
  await expect(qw.getByText(/balance 75/)).toBeVisible();
  await click('Use');
  await expect(qw.locator('.zai-card').getByText('Active',{exact:true})).toBeVisible();
  await click('Close');await click('Settings');
  await expect(qw.getByText('Sticky failover',{exact:true}).first()).toBeVisible();
  await click('Models');
  await qw.getByLabel('Search QwenWork models').fill('chat');
  await click('Accounts');await click('Models');
  await expect(qw.getByLabel('Search QwenWork models')).toHaveValue('chat');
  await qw.getByLabel('Search QwenWork models').fill('');
  await click('Enable and import');
  await expect(qw.getByRole('button',{name:'Playground'})).toHaveCount(2);
  await click('Routing');await page.getByRole('dialog',{name:'Routes for QwenWork'}).waitFor();
  await page.keyboard.press('Escape');
  await qw.getByRole('row').filter({hasText:'messages'}).getByRole('button',{name:'Playground'}).click();
  await expect(page.locator('.pg-models')).toContainText('qwenwork/messages');
  await page.locator('.provider-topbar').getByRole('button',{name:'QwenWork'}).click();
  await click('Back to Polygate');
  await expect(page.getByRole('heading',{name:'Playground',level:1})).toBeVisible();
});
console.log(results.join('\n')); console.log(errs.length ? '\nnetwork/page problems:\n' + [...new Set(errs)].join('\n') : '\nno network or page errors');
failures += errs.length;
} catch (error) { failures++; console.error(error); }
finally {
  try { await browser?.close(); } catch (error) { failures++; console.error(error); }
  if (child && child.exitCode === null) await new Promise(resolve => { child.once('exit', resolve); if(process.env.PG_V2==='1')child.stdin.end();else child.kill(); setTimeout(resolve, 5000).unref(); });
  if (mock) { mock.closeAllConnections(); await new Promise(resolve => mock.close(resolve)); }
  try { rmSync(state, { recursive: true, force: true }); } catch (error) { failures++; console.error(error); }
}
process.exitCode = failures ? 1 : 0;
