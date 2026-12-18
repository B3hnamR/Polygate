import { afterEach, beforeEach, expect, test } from 'bun:test';
import { settings } from '../backend/state';
import {
  __mailTiming,
  clearBlockedDomains,
  configureEmailRouting,
  deployMailWorker,
  domainDeliveryStatus,
  isMailReady,
  markDomainBlocked,
  pollVerificationLink,
  publicMailSettings,
  testWorkerInbox,
  updateMailSettings,
  usableMailDomains,
} from '../backend/providers/zai/mail';

const realFetch = globalThis.fetch;
const ACCOUNT_ID = '0123456789abcdef0123456789abcdef';
const ZONE_ID = 'fedcba9876543210fedcba9876543210';

beforeEach(() => {
  __mailTiming.verifyDelayMs = 0;
  if (settings.zai) delete settings.zai.mail;
});

afterEach(() => {
  globalThis.fetch = realFetch;
  if (settings.zai) delete settings.zai.mail;
});

test('deployMailWorker creates KV namespace, uploads worker with KV+INBOX_SECRET, enables workers.dev, and masks secrets in publicMailSettings', async () => {
  const calls: { url: string; method: string; headers: Headers; body: any }[] = [];

  globalThis.fetch = (async (url: any, init: any = {}) => {
    const u = String(url);
    const method = init.method || 'GET';
    const headers = new Headers(init.headers);
    calls.push({ url: u, method, headers, body: init.body });

    if (u.includes('/accounts?')) return Response.json({ success: true, result: [{ id: ACCOUNT_ID, name: 'Primary' }] });
    if (u.endsWith('/workers/subdomain')) return Response.json({ success: true, result: { subdomain: 'acme' } });
    if (u.includes('/storage/kv/namespaces') && method === 'GET') return Response.json({ success: true, result: [] });
    if (u.includes('/storage/kv/namespaces') && method === 'POST') return Response.json({ success: true, result: { id: 'kv_123', title: 'MAIL' } });
    if (u.endsWith('/workers/scripts/zai-mail') && method === 'PUT') return Response.json({ success: true, result: {} });
    if (u.endsWith('/workers/scripts/zai-mail/subdomain') && method === 'POST') return Response.json({ success: true, result: { enabled: true } });
    if (u.startsWith('https://zai-mail.acme.workers.dev/inbox')) return Response.json([]);
    return Response.json({ success: false, errors: [{ message: 'unexpected ' + u }] }, { status: 404 });
  }) as any;

  const res = await deployMailWorker({ cfApiToken: 'cf_secret_tok_12345' });
  expect(res.ok).toBe(true);
  expect(res.kvId).toBe('kv_123');
  expect(res.workerUrl).toBe('https://zai-mail.acme.workers.dev');
  expect(res.inboxUrl).toBe('https://zai-mail.acme.workers.dev/inbox');

  const put = calls.find(c => c.method === 'PUT' && c.url.endsWith('/workers/scripts/zai-mail'))!;
  const fd = put.body as FormData;
  const meta = JSON.parse(await (fd.get('metadata') as Blob).text());
  expect(meta.main_module).toBe('index.js');
  expect(meta.bindings[0]).toEqual({ type: 'kv_namespace', name: 'MAIL', namespace_id: 'kv_123' });
  expect(meta.bindings[1].type).toBe('secret_text');
  expect(meta.bindings[1].name).toBe('INBOX_SECRET');
  const workerJs = await (fd.get('index.js') as Blob).text();
  expect(workerJs).toContain('async email(message, env');

  const pub = publicMailSettings();
  expect(pub.cfApiToken).toBe('••••••••');
  expect(pub.inboxSecret).toBe('••••••••');
  expect(pub.cfApiTokenSet).toBe(true);
  expect(pub.inboxSecretSet).toBe(true);
});

test('configureEmailRouting guards existing catch-all rules behind confirmationFingerprint and verifies readback', async () => {
  updateMailSettings({ cfApiToken: 'cf_tok_123456', inboxUrl: 'https://zai-mail.acme.workers.dev/inbox', inboxSecret: 'sec_123' });

  let catchAllRule: any = {
    enabled: true,
    matchers: [{ type: 'all' }],
    actions: [{ type: 'forward', value: ['admin@gmail.com'] }],
  };
  let routingEnabled = false;

  globalThis.fetch = (async (url: any, init: any = {}) => {
    const u = String(url);
    const method = init.method || 'GET';
    if (u.startsWith('https://zai-mail.acme.workers.dev/inbox')) return Response.json([]);
    if (u.includes('/zones?name=example.com')) {
      return Response.json({ success: true, result: [{ id: ZONE_ID, name: 'example.com', status: 'active' }] });
    }
    if (u.endsWith('/email/routing/rules/catch_all')) {
      if (method === 'PUT') {
        catchAllRule = JSON.parse(String(init.body));
        return Response.json({ success: true, result: catchAllRule });
      }
      return Response.json({ success: true, result: catchAllRule });
    }
    if (u.endsWith('/email/routing/dns') && method === 'POST') {
      routingEnabled = true;
      return Response.json({ success: true, result: {} });
    }
    if (u.endsWith('/email/routing')) {
      return Response.json({ success: true, result: { enabled: routingEnabled, status: 'ready' } });
    }
    if (u.includes('/dns_records?')) {
      return Response.json({ success: true, result: [1, 2, 3].map(i => ({ name: 'example.com', content: `route${i}.mx.cloudflare.net` })) });
    }
    return Response.json({ success: false }, { status: 404 });
  }) as any;

  // First call detects existing forwarding rule and asks for confirmation
  const prompt = await configureEmailRouting('example.com');
  expect(prompt.ok).toBe(false);
  expect(prompt.needsConfirmation).toBe(true);
  expect(typeof prompt.confirmationFingerprint).toBe('string');

  // Wrong fingerprint refuses overwrite
  const mismatch = await configureEmailRouting('example.com', { replaceExisting: true, confirmationFingerprint: 'wrong' });
  expect(mismatch.ok).toBe(false);
  expect(mismatch.needsConfirmation).toBe(true);

  // Matching fingerprint applies catch-all and marks domain routed
  const applied = await configureEmailRouting('example.com', {
    replaceExisting: true,
    confirmationFingerprint: prompt.confirmationFingerprint,
  });
  expect(applied.ok).toBe(true);
  expect(applied.routingStatus).toBe('routed');
  expect(isMailReady()).toBe(false);
  expect((await testWorkerInbox()).ok).toBe(true);
  expect(isMailReady()).toBe(false);
  expect((await domainDeliveryStatus('example.com')).ok).toBe(true);
  expect(isMailReady()).toBe(true);
  expect(usableMailDomains()).toEqual(['example.com']);

  // Domain blocklist filters out blocked domains cleanly
  markDomainBlocked('example.com');
  expect(usableMailDomains()).toEqual([]);
  clearBlockedDomains();
  expect(usableMailDomains()).toEqual(['example.com']);
});

test('testWorkerInbox validates endpoint errors and pollVerificationLink retrieves newest verification link', async () => {
  updateMailSettings({ inboxUrl: 'https://zai-mail.acme.workers.dev/inbox', inboxSecret: 'sec_ok' });

  globalThis.fetch = (async (url: any) => {
    const u = String(url);
    if (u.includes('k=bad')) return new Response('', { status: 401 });
    if (u.includes('to=alice%40example.com')) {
      return Response.json([{ to: 'alice@example.com', from: 'noreply@z.ai', subject: 'Verify', link: 'https://chat.z.ai/verify?t=123', ts: Date.now() }]);
    }
    return Response.json([]);
  }) as any;

  expect((await testWorkerInbox('https://zai-mail.acme.workers.dev/inbox', 'bad')).ok).toBe(false);
  expect((await testWorkerInbox('https://zai-mail.acme.workers.dev/inbox', 'sec_ok')).ok).toBe(true);

  const msg = await pollVerificationLink('alice@example.com', { timeoutMs: 500, intervalMs: 50 });
  expect(msg?.link).toBe('https://chat.z.ai/verify?t=123');
});
