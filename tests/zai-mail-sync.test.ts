import { afterAll, afterEach, beforeAll, beforeEach, expect, test } from 'bun:test';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { settings, stateDir } from '../backend/state';
import { preserveTestState } from './setup';
import { __mailTiming, configureEmailRouting, deployMailWorker, domainDeliveryStatus, isCustomInboxUrl, isMailReady, mailPreflight, mailState, normalizeInboxUrl, publicMailSettings, testWorkerInbox, updateMailSettings, usableMailDomains } from '../backend/providers/zai/mail';
import { chromiumInstallArgs } from '../backend/providers/zai/doctor';

const ACCOUNT = '0123456789abcdef0123456789abcdef';
const SECOND = '1123456789abcdef0123456789abcdef';
const MX = ['route1.mx.cloudflare.net', 'route2.mx.cloudflare.net', 'route3.mx.cloudflare.net'];
const realFetch = globalThis.fetch;
let restore: () => void;
let oldDelay: number;
let zoneStatus: string;
let zoneAccount: string;
let records: any[];
let rule: any;
let accounts: any[];
let calls: { url: URL; method: string }[];
const success = (result: any) => Response.json({ success: true, result });

beforeAll(() => { restore = preserveTestState(); oldDelay = __mailTiming.verifyDelayMs; });
beforeEach(() => {
  __mailTiming.verifyDelayMs = 0;
  settings.zai = { active: '', accounts: [] };
  updateMailSettings({ cfApiToken: 'mail-token-fixture', cfAccountId: ACCOUNT,
    inboxUrl: 'https://mail.fixture.workers.dev/inbox', inboxSecret: 'inbox-fixture', domains: ['example.com'] });
  mailState().domains![0].routingStatus = 'routed';
  zoneStatus = 'active'; zoneAccount = ACCOUNT; calls = [];
  records = MX.map(content => ({ name: 'example.com', content }));
  accounts = [{ id: ACCOUNT, name: 'Primary' }];
  rule = { enabled: true, matchers: [{ type: 'all' }], actions: [{ type: 'worker', value: ['zai-mail'] }] };
  globalThis.fetch = (async (input: any, init: any = {}) => {
    const url = new URL(String(input)); const method = init.method || 'GET'; calls.push({ url, method });
    if (url.hostname === 'mail.fixture.workers.dev') return Response.json([]);
    if (url.pathname.endsWith('/accounts')) return success(accounts);
    if (url.pathname.endsWith('/workers/subdomain')) return success({ subdomain: 'fixture' });
    if (url.pathname.endsWith('/zones')) return success([{ id: 'zone-fixture', name: 'example.com', status: zoneStatus, account: { id: zoneAccount } }]);
    if (url.pathname.endsWith('/dns_records')) return success(records);
    if (url.pathname.endsWith('/catch_all')) {
      if (method === 'PUT') rule = JSON.parse(init.body);
      return success(rule);
    }
    if (url.pathname.endsWith('/email/routing')) return success({ enabled: true });
    throw new Error(`Unmocked request: ${url}`);
  }) as typeof fetch;
});
afterEach(() => { globalThis.fetch = realFetch; });
afterAll(() => { __mailTiming.verifyDelayMs = oldDelay; restore(); });

test('delivery proof requires zone, exclusive catch-all and all apex MX hosts; persists without public fingerprints', async () => {
  expect(isMailReady()).toBe(false);
  await testWorkerInbox();
  expect(isMailReady()).toBe(false);
  records.push({ name: 'unrelated.example.com', content: 'foreign.example.net' });
  records[0].content = 'ROUTE1.MX.CLOUDFLARE.NET.';
  const result = await domainDeliveryStatus('@EXAMPLE.COM');
  expect(result.ok).toBe(true);
  expect(result.mx?.hosts).toEqual(MX);
  expect(isMailReady()).toBe(true);
  expect(usableMailDomains()).toEqual(['example.com']);
  expect(publicMailSettings().domains[0].delivery?.ok).toBe(true);
  expect((await domainDeliveryStatus('example.com', { domain: 'example.com' } as any)).ok).toBe(true);
  expect(publicMailSettings().domains[0].delivery?.ok).toBe(true);
  expect(JSON.stringify(publicMailSettings())).not.toContain('deliveryFingerprint');
  expect(calls.every(c => c.method === 'GET')).toBe(true);
  const encrypted = readFileSync(join(stateDir, 'settings.vault')).toString();
  expect(encrypted).not.toContain('mail-token-fixture');
  expect(encrypted).not.toContain('inbox-fixture');
  // The verification is persisted as part of the vault, not transient UI state.
  settings.zai!.mail = JSON.parse(JSON.stringify(settings.zai!.mail));
  expect(isMailReady()).toBe(true);
});

test('missing and foreign MX records fail delivery without destructive deletion', async () => {
  records = [{ name: 'example.com', content: 'old-provider.example.net' }];
  const missing = await domainDeliveryStatus('example.com');
  expect(missing.mx?.missing).toEqual(MX);
  expect(missing.mx?.foreign).toEqual(['old-provider.example.net']);
  records.push(...MX.map(content => ({ name: 'example.com', content })));
  const foreign = await domainDeliveryStatus('example.com');
  expect(foreign.ok).toBe(false);
  expect(foreign.error).toContain('Foreign MX');
  expect(calls.every(c => c.method === 'GET')).toBe(true);
});

test('inactive or unknown zones and account mismatch cannot prove delivery', async () => {
  for (const status of ['pending', '']) {
    zoneStatus = status;
    expect((await domainDeliveryStatus('example.com')).zoneOk).toBe(false);
  }
  zoneStatus = 'active'; zoneAccount = SECOND;
  expect((await domainDeliveryStatus('example.com')).ok).toBe(false);
});

test('wrong worker, disabled rule, additional destinations and non-catch-all rules fail delivery', async () => {
  for (const bad of [
    { ...rule, enabled: false },
    { ...rule, actions: [{ type: 'worker', value: ['other-worker'] }] },
    { ...rule, actions: [...rule.actions, { type: 'forward', value: ['owner@example.net'] }] },
    { ...rule, matchers: [{ type: 'literal', field: 'to', value: 'user@example.com' }] },
  ]) {
    rule = bad;
    expect((await domainDeliveryStatus('example.com')).catchAllOk).toBe(false);
  }
});

test('worker, account, inbox secret, domain removal and enablement changes invalidate verification', async () => {
  for (const patch of [{ workerName: 'new-mail' }, { cfAccountId: SECOND }, { inboxSecret: 'new-secret' },
    { domains: [{ domain: 'example.com', enabled: false }] }, { domains: [] }]) {
    updateMailSettings({ workerName: 'zai-mail', cfAccountId: ACCOUNT, inboxSecret: 'inbox-fixture', domains: ['example.com'] });
    mailState().domains![0].routingStatus = 'routed';
    await testWorkerInbox(); await domainDeliveryStatus('example.com');
    expect(isMailReady()).toBe(true);
    updateMailSettings(patch);
    expect(isMailReady()).toBe(false);
    expect(publicMailSettings().domains[0]?.delivery).toBeUndefined();
  }
});

test('public domain patches cannot forge routing or delivery and invalid patches are atomic', async () => {
  updateMailSettings({ domains: [{ domain: 'new.example.com', routingStatus: 'ready', zoneId: 'forged', delivery: { ok: true } }] });
  expect(mailState().domains![0].routingStatus).toBeUndefined();
  expect(mailState().domains![0].zoneId).toBeUndefined();
  const before = JSON.stringify(mailState());
  expect(() => updateMailSettings({ cfApiToken: 'replacement', domains: ['not a domain'] })).toThrow();
  expect(JSON.stringify(mailState())).toBe(before);
  expect(() => updateMailSettings({ inboxUrl: 'https://user:password@worker.test/inbox' })).toThrow();
});

test('routing invalidates old delivery and keeps approval fingerprint guard', async () => {
  await testWorkerInbox(); await domainDeliveryStatus('example.com');
  rule = { enabled: true, matchers: [{ type: 'all' }], actions: [{ type: 'forward', value: ['owner@example.net'] }] };
  const review = await configureEmailRouting('example.com');
  expect(review.needsConfirmation).toBe(true);
  expect(isMailReady()).toBe(false);
  const refused = await configureEmailRouting('example.com', { replaceExisting: true, confirmationFingerprint: 'stale' });
  expect(refused.needsConfirmation).toBe(true);
  expect(calls.every(c => c.method === 'GET')).toBe(true);
  const applied = await configureEmailRouting('example.com', { replaceExisting: true, confirmationFingerprint: review.confirmationFingerprint });
  expect(applied.ok).toBe(true);
  expect(isMailReady()).toBe(false);
  await domainDeliveryStatus('example.com');
  expect(isMailReady()).toBe(true);
});

test('late delivery proof cannot overwrite changed configuration or an overlapping newer check', async () => {
  const mock = globalThis.fetch;
  let release!: (response: Response) => void;
  globalThis.fetch = (async (input: any, init: any) => {
    if (String(input).includes('/dns_records')) return new Promise<Response>(resolve => { release = resolve; });
    return mock(input, init);
  }) as typeof fetch;
  const pending = domainDeliveryStatus('example.com');
  while (!release) await Promise.resolve();
  updateMailSettings({ workerName: 'new-mail' });
  release(success(records)); await pending;
  expect(publicMailSettings().domains[0].delivery).toBeUndefined();
  updateMailSettings({ workerName: 'zai-mail' });
  release = undefined as any;
  const older = domainDeliveryStatus('example.com');
  while (!release) await Promise.resolve();
  globalThis.fetch = mock;
  rule.enabled = false;
  expect((await domainDeliveryStatus('example.com')).ok).toBe(false);
  release(success(records)); await older;
  expect(publicMailSettings().domains[0].delivery?.ok).toBe(false);
});

test('preflight supplies account picker and blocks invalid account selection without writing Cloudflare', async () => {
  updateMailSettings({ cfAccountId: '' }); accounts.push({ id: SECOND, name: 'Second account' });
  const choices = await mailPreflight();
  expect(choices.blocking).toBe(true);
  expect(choices.accounts).toHaveLength(2);
  expect(choices.checks.some(c => c.name === 'cloudflare' && c.status === 'fail')).toBe(true);
  expect((await mailPreflight({ cfAccountId: ACCOUNT })).ok).toBe(true);
  expect((await mailPreflight({ cfAccountId: 'ffffffffffffffffffffffffffffffff' })).blocking).toBe(true);
  expect(calls.every(c => c.method === 'GET')).toBe(true);
  expect(choices.caveat).toContain('write permissions');
});

test('secrets and encoded secrets are scrubbed from inbox errors and unsaved account names', async () => {
  const secret = 'private/key+with space';
  updateMailSettings({ inboxSecret: secret });
  globalThis.fetch = (async () => { throw new Error(`failed ${secret} ${encodeURIComponent(secret)}`); }) as unknown as typeof fetch;
  const inbox = await testWorkerInbox();
  expect(JSON.stringify(inbox)).not.toContain(secret);
  expect(JSON.stringify(inbox)).not.toContain(encodeURIComponent(secret));
  globalThis.fetch = (async (input: any) => String(input).includes('/accounts?')
    ? success([{ id: ACCOUNT, name: `Account ${secret}` }]) : success({})) as typeof fetch;
  const preflight = await mailPreflight({ cfApiToken: secret });
  expect(JSON.stringify(preflight)).not.toContain(secret);
});

test('paginated DNS detects foreign MX on later pages and API failure withdraws proof', async () => {
  const mock = globalThis.fetch;
  globalThis.fetch = (async (input: any, init: any) => {
    const url = new URL(String(input));
    if (url.pathname.endsWith('/dns_records')) return Response.json({ success: true,
      result: url.searchParams.get('page') === '1' ? records : [{ name: 'example.com', content: 'foreign.example.net' }], result_info: { total_pages: 2 } });
    return mock(input, init);
  }) as typeof fetch;
  expect((await domainDeliveryStatus('example.com')).mx?.foreign).toEqual(['foreign.example.net']);
  globalThis.fetch = mock;
  await domainDeliveryStatus('example.com');
  globalThis.fetch = (async (input: any, init: any) => String(input).includes('/dns_records')
    ? Response.json({ success: false, errors: [{ message: 'Denied mail-token-fixture' }] }, { status: 403 }) : mock(input, init)) as typeof fetch;
  const failed = await domainDeliveryStatus('example.com');
  expect(failed.mx?.ok).toBeNull();
  expect(publicMailSettings().domains[0].delivery?.ok).toBe(false);
  expect(JSON.stringify(failed)).not.toContain('mail-token-fixture');
});

test('unsaved delivery credentials do not persist readiness', async () => {
  expect((await domainDeliveryStatus('example.com', { cfApiToken: 'unsaved-token' })).ok).toBe(true);
  expect(publicMailSettings().domains[0].delivery).toBeUndefined();
});

test('UI exposes four steps, preflight account picker and saved delivery action without deployment machinery', () => {
  const source = readFileSync(join(import.meta.dir, '../src/providers/zai/mail.tsx'), 'utf8');
  for (const title of ['1. Signup domains', '2. Cloudflare access', '3. Verification inbox', '4. Mail routing and delivery']) expect(source).toContain(title);
  expect(source).toContain('/admin/zai/mail/preflight');
  expect(source).toContain('/admin/zai/mail/delivery');
  expect(source).toContain('Visible Cloudflare accounts');
  expect(source).not.toContain('deploy-progress');
  expect(source).toContain('Use a custom domain (recommended if workers.dev is blocked)');
  expect(source).toContain('useConfirm');
  expect(source).toContain("title: 'Remove domain'");
});

test('normalizeInboxUrl normalizes bare custom domains, preserves them across redeploy, and flags workers.dev blocks', async () => {
  expect(normalizeInboxUrl('https://mail.example.com')).toBe('https://mail.example.com/inbox');
  expect(normalizeInboxUrl('https://mail.example.com/')).toBe('https://mail.example.com/inbox');
  expect(normalizeInboxUrl('https://mail.example.com/inbox/')).toBe('https://mail.example.com/inbox');
  expect(isCustomInboxUrl('https://mail.example.com/inbox')).toBe(true);
  expect(isCustomInboxUrl('https://zai-mail.acme.workers.dev/inbox')).toBe(false);
  expect(() => normalizeInboxUrl('https://mail.example.com/other')).toThrow();
  expect(() => normalizeInboxUrl('https://mail.example.com/inbox?a=1')).toThrow();

  updateMailSettings({ inboxUrl: 'https://mail.example.com' });
  expect(mailState().inboxUrl).toBe('https://mail.example.com/inbox');

  const probedUrls: string[] = [];
  globalThis.fetch = (async (input: any, init: any = {}) => {
    const rawUrl = String(input);
    const u = new URL(rawUrl);
    if (u.hostname === 'mail.example.com') {
      probedUrls.push(rawUrl);
      return Response.json([]);
    }
    if (u.pathname.endsWith('/workers/subdomain')) return success({ subdomain: 'acme' });
    if (u.pathname.endsWith('/storage/kv/namespaces') && (!init.method || init.method === 'GET')) {
      return Response.json({ success: true, result: [{ id: 'kv1', title: 'MAIL' }] });
    }
    if (u.pathname.includes('/workers/scripts/')) return success({});
    return success({});
  }) as typeof fetch;

  const deployed = await deployMailWorker();
  expect(deployed.ok).toBe(true);
  expect(deployed.inboxUrl).toBe('https://mail.example.com/inbox');
  expect(mailState().inboxUrl).toBe('https://mail.example.com/inbox');
  expect(probedUrls.some(u => u.startsWith('https://mail.example.com/inbox?k='))).toBe(true);

  globalThis.fetch = (async () => { throw new Error('TLS handshake EOF'); }) as unknown as typeof fetch;
  const blockedWorkersDev = await testWorkerInbox('https://zai-mail.acme.workers.dev/inbox', 'sec');
  expect(blockedWorkersDev.ok).toBe(false);
  expect(blockedWorkersDev.workersDevBlocked).toBe(true);
  expect(blockedWorkersDev.error).toContain('Custom Domain');

  const failedCustom = await testWorkerInbox('https://mail.example.com/inbox', 'sec');
  expect(failedCustom.ok).toBe(false);
  expect(failedCustom.workersDevBlocked).toBeUndefined();
  expect(failedCustom.error).toContain('custom domain DNS');
});

test('Doctor Chromium repair supports --force reinstall fallback args', () => {
  expect(chromiumInstallArgs(false)).toEqual(['-m', 'playwright', 'install', 'chromium']);
  expect(chromiumInstallArgs(true)).toEqual(['-m', 'playwright', 'install', '--force', 'chromium']);
});

test('dashboard-configured Cloudflare routing passes delivery check and becomes usable without Configure Routing', async () => {
  await testWorkerInbox();
  delete mailState().domains![0].routingStatus;
  mailState().domains![0].delivery = undefined;
  mailState().domains![0].deliveryFingerprint = undefined;

  expect(usableMailDomains()).toEqual([]);
  expect(isMailReady()).toBe(false);

  const check = await domainDeliveryStatus('example.com');
  expect(check.ok).toBe(true);
  expect(mailState().domains![0].routingStatus).toBe('routed');
  expect(usableMailDomains()).toEqual(['example.com']);
  expect(isMailReady()).toBe(true);
  expect(publicMailSettings().domains[0].delivery?.ok).toBe(true);
});

test('one unverified routed domain does not block another verified domain from being ready', async () => {
  await testWorkerInbox();
  updateMailSettings({
    domains: [
      { domain: 'example.com', enabled: true },
      { domain: 'second.example', enabled: true },
    ],
    rotateDomains: true,
    activeDomain: 'example.com',
  });
  mailState().domains![1].routingStatus = 'routed';

  expect((await domainDeliveryStatus('example.com')).ok).toBe(true);
  expect(usableMailDomains()).toEqual(['example.com']);
  expect(isMailReady()).toBe(true);
});
