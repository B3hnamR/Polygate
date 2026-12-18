import { test, expect } from 'bun:test';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { preserveTestState } from './setup';
import { settings } from '../backend/state';
import { pollVerificationCode, pollVerificationLink, updateMailSettings } from '../backend/providers/zai/mail';

const workerSource = readFileSync(path.resolve(import.meta.dir, '..', 'resources', 'mail-worker', 'src', 'index.js'), 'utf8');
const worker = await import('data:text/javascript;base64,' + Buffer.from(workerSource).toString('base64'));

function kv() {
  const store = new Map<string, string>();
  return {
    store,
    async put(key: string, value: string) { store.set(key, value); },
    async get(key: string) { return store.get(key) ?? null; },
    async list({ prefix }: { prefix: string }) {
      return { keys: [...store.keys()].filter(k => k.startsWith(prefix)).map(name => ({ name })), list_complete: true };
    },
  };
}

async function deliver(raw: string, to = 'alice@example.com') {
  const MAIL = kv();
  const env = { MAIL, INBOX_SECRET: 'sec' };
  const stream = new ReadableStream({
    start(controller) { controller.enqueue(new TextEncoder().encode(raw)); controller.close(); },
  });
  await worker.default.email({ to, from: 'noreply@qwenwork.ai', headers: new Headers({ subject: 'Verify your email' }), raw: stream }, env);
  return { MAIL, env };
}

async function inbox(env: any, to?: string) {
  const url = new URL('https://worker.test/inbox?k=sec' + (to ? '&to=' + encodeURIComponent(to) : ''));
  const r = await worker.default.fetch(new Request(url), env);
  return r.json();
}

test('the worker still extracts z.ai verify links and stores them under the link pointer', async () => {
  const raw = 'Content-Type: text/plain\r\n\r\nWelcome! Verify here: https://chat.z.ai/verify_email?t=abc123 thanks';
  const { MAIL, env } = await deliver(raw);
  const rec = JSON.parse(MAIL.store.get('link:alice@example.com')!);
  expect(rec.link).toBe('https://chat.z.ai/verify_email?t=abc123');
  expect(rec.code).toBeNull();
  expect(await inbox(env, 'alice@example.com')).toMatchObject({ link: 'https://chat.z.ai/verify_email?t=abc123' });
});

test('the worker extracts a QwenWork verification code from plain, html and base64 bodies', async () => {
  const plain = await deliver('Content-Type: text/plain\r\n\r\nYour QwenWork verification code is 482913. It expires in 10 minutes.');
  expect(JSON.parse(plain.MAIL.store.get('code:alice@example.com')!).code).toBe('482913');
  expect(await inbox(plain.env, 'alice@example.com')).toMatchObject({ code: '482913' });

  const html = await deliver('Content-Type: text/html\r\n\r\n<p>Your code: <b>123456</b></p><p>Do not share it.</p>');
  expect(JSON.parse(html.MAIL.store.get('code:alice@example.com')!).code).toBe('123456');

  const b64 = await deliver('Content-Type: text/plain\r\nContent-Transfer-Encoding: base64\r\n\r\n' + Buffer.from('Verification code: 654321').toString('base64'));
  expect(JSON.parse(b64.MAIL.store.get('code:alice@example.com')!).code).toBe('654321');

  const multipart = await deliver([
    'Content-Type: multipart/alternative; boundary="b1"',
    '',
    '--b1',
    'Content-Type: text/plain',
    '',
    'code 555444',
    '--b1',
    'Content-Type: text/html',
    '',
    '<p>555444</p>',
    '--b1--',
  ].join('\r\n'));
  expect(JSON.parse(multipart.MAIL.store.get('code:alice@example.com')!).code).toBe('555444');
});

test('a linkless code mail cannot clobber a stored verification link', async () => {
  const MAIL = kv();
  const env = { MAIL, INBOX_SECRET: 'sec' };
  const send = (raw: string) => {
    const stream = new ReadableStream({ start(c) { c.enqueue(new TextEncoder().encode(raw)); c.close(); } });
    return worker.default.email({ to: 'alice@example.com', from: 'noreply@qwenwork.ai', headers: new Headers(), raw: stream }, env);
  };
  await send('Content-Type: text/plain\r\n\r\nVerify: https://chat.z.ai/verify_email?t=keep');
  await send('Content-Type: text/plain\r\n\r\nYour code is 777888');
  const stored = await inbox(env, 'alice@example.com');
  expect(stored.link).toBe('https://chat.z.ai/verify_email?t=keep');
  expect(JSON.parse(MAIL.store.get('code:alice@example.com')!).code).toBe('777888');
});

test('the worker also accepts generic verify/confirm links and stays fail-closed', async () => {
  const { MAIL, env } = await deliver('Content-Type: text/plain\r\n\r\nConfirm: https://qwenwork.ai/activate?token=xyz.');
  expect(JSON.parse(MAIL.store.get('link:alice@example.com')!).link).toBe('https://qwenwork.ai/activate?token=xyz');
  const noSecret = await worker.default.fetch(new Request('https://worker.test/inbox'), { MAIL: kv() });
  expect(noSecret.status).toBe(503);
  const wrong = await worker.default.fetch(new Request('https://worker.test/inbox?k=bad'), env);
  expect(wrong.status).toBe(401);
});

test('pollVerificationCode retrieves the newest code and ignores link-only mail', async () => {
  const restore = preserveTestState();
  const realFetch = globalThis.fetch;
  try {
    updateMailSettings({ inboxUrl: 'https://zai-mail.acme.workers.dev/inbox', inboxSecret: 'sec_ok' });
    globalThis.fetch = (async (url: any) => {
      const u = String(url);
      if (u.includes('to=alice%40example.com')) {
        return Response.json([
          { to: 'alice@example.com', from: 'noreply@z.ai', subject: 'Verify', link: 'https://chat.z.ai/verify?t=1', ts: Date.now() },
          { to: 'alice@example.com', from: 'noreply@qwenwork.ai', subject: 'Code', link: null, code: '482913', ts: Date.now() },
        ]);
      }
      return Response.json([]);
    }) as any;
    const msg = await pollVerificationCode('alice@example.com', { timeoutMs: 500, intervalMs: 50 });
    expect(msg?.code).toBe('482913');
    const link = await pollVerificationLink('alice@example.com', { timeoutMs: 500, intervalMs: 50 });
    expect(link?.link).toBe('https://chat.z.ai/verify?t=1');
    expect(await pollVerificationCode('nobody@example.com', { timeoutMs: 200, intervalMs: 50 })).toBeNull();
  } finally {
    globalThis.fetch = realFetch;
    restore();
  }
});

test('worker ignores CSS hex colors for OTP, targets ?kind=code, and pollVerificationCode accepts single-object worker answers', async () => {
  const restore = preserveTestState();
  const realFetch = globalThis.fetch;
  try {
    const htmlWithCss = [
      'Content-Type: text/html',
      '',
      '<style>body { color: #000000; background: #123456; }</style>',
      '<p style="color:#654321">Your verification code is <strong>908172</strong>.</p>',
    ].join('\r\n');
    const MAIL = kv();
    const env = { MAIL, INBOX_SECRET: 'sec' };
    const send = (raw: string) => {
      const stream = new ReadableStream({ start(c) { c.enqueue(new TextEncoder().encode(raw)); c.close(); } });
      return worker.default.email({ to: 'alice@example.com', from: 'noreply@qwenwork.ai', headers: new Headers(), raw: stream }, env);
    };
    await send('Content-Type: text/plain\r\n\r\nVerify: https://chat.z.ai/verify_email?t=keep');
    await send(htmlWithCss);
    expect(JSON.parse(MAIL.store.get('code:alice@example.com')!).code).toBe('908172');

    updateMailSettings({ inboxUrl: 'https://zai-mail.acme.workers.dev/inbox', inboxSecret: 'sec' });
    globalThis.fetch = (async (url: any) => worker.default.fetch(new Request(String(url)), env)) as any;
    const polledCode = await pollVerificationCode('alice@example.com', { timeoutMs: 500, intervalMs: 50 });
    expect(polledCode?.code).toBe('908172');
    const polledLink = await pollVerificationLink('alice@example.com', { timeoutMs: 500, intervalMs: 50 });
    expect(polledLink?.link).toBe('https://chat.z.ai/verify_email?t=keep');
  } finally {
    globalThis.fetch = realFetch;
    restore();
  }
});
