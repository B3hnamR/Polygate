// Exercise the deployed JavaScript source with local Web APIs and an in-memory KV.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import worker from '../resources/mail-worker/src/index.js';

function kv() {
  const store = new Map();
  return {
    store,
    async put(key, value) { store.set(key, value); },
    async get(key) { return store.get(key) ?? null; },
    async list({ prefix }) {
      return { keys: [...store.keys()].filter(k => k.startsWith(prefix)).map(name => ({ name })), list_complete: true };
    },
  };
}

async function deliver(raw, to = 'alice@example.com') {
  const MAIL = kv();
  const env = { MAIL, INBOX_SECRET: 'sec' };
  const stream = new ReadableStream({
    start(controller) { controller.enqueue(new TextEncoder().encode(raw)); controller.close(); },
  });
  await worker.email({ to, from: 'noreply@qwenwork.ai', headers: new Headers({ subject: 'Verify your email' }), raw: stream }, env);
  return { MAIL, env };
}

async function inbox(env, to) {
  const url = new URL('https://worker.test/inbox?k=sec' + (to ? '&to=' + encodeURIComponent(to) : ''));
  const r = await worker.fetch(new Request(url), env);
  return r.json();
}

test('the worker still extracts z.ai verify links and stores them under the link pointer', async () => {
  const raw = 'Content-Type: text/plain\r\n\r\nWelcome! Verify here: https://chat.z.ai/verify_email?t=abc123 thanks';
  const { MAIL, env } = await deliver(raw);
  const rec = JSON.parse(MAIL.store.get('link:alice@example.com'));
  assert.equal(rec.link, 'https://chat.z.ai/verify_email?t=abc123');
  assert.equal(rec.code, null);
  assert.equal((await inbox(env, 'alice@example.com')).link, 'https://chat.z.ai/verify_email?t=abc123');
});

test('the worker extracts a QwenWork verification code from plain, html and base64 bodies', async () => {
  const plain = await deliver('Content-Type: text/plain\r\n\r\nYour QwenWork verification code is 482913. It expires in 10 minutes.');
  assert.equal(JSON.parse(plain.MAIL.store.get('code:alice@example.com')).code, '482913');
  assert.equal((await inbox(plain.env, 'alice@example.com')).code, '482913');

  const html = await deliver('Content-Type: text/html\r\n\r\n<p>Your code: <b>123456</b></p><p>Do not share it.</p>');
  assert.equal(JSON.parse(html.MAIL.store.get('code:alice@example.com')).code, '123456');

  const b64 = await deliver('Content-Type: text/plain\r\nContent-Transfer-Encoding: base64\r\n\r\n' + Buffer.from('Verification code: 654321').toString('base64'));
  assert.equal(JSON.parse(b64.MAIL.store.get('code:alice@example.com')).code, '654321');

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
  assert.equal(JSON.parse(multipart.MAIL.store.get('code:alice@example.com')).code, '555444');
});

test('a linkless code mail cannot clobber a stored verification link', async () => {
  const MAIL = kv();
  const env = { MAIL, INBOX_SECRET: 'sec' };
  const send = (raw) => {
    const stream = new ReadableStream({ start(c) { c.enqueue(new TextEncoder().encode(raw)); c.close(); } });
    return worker.email({ to: 'alice@example.com', from: 'noreply@qwenwork.ai', headers: new Headers(), raw: stream }, env);
  };
  await send('Content-Type: text/plain\r\n\r\nVerify: https://chat.z.ai/verify_email?t=keep');
  await send('Content-Type: text/plain\r\n\r\nYour code is 777888');
  const stored = await inbox(env, 'alice@example.com');
  assert.equal(stored.link, 'https://chat.z.ai/verify_email?t=keep');
  assert.equal(JSON.parse(MAIL.store.get('code:alice@example.com')).code, '777888');
});

test('the worker also accepts generic verify/confirm links and stays fail-closed', async () => {
  const { MAIL, env } = await deliver('Content-Type: text/plain\r\n\r\nConfirm: https://qwenwork.ai/activate?token=xyz.');
  assert.equal(JSON.parse(MAIL.store.get('link:alice@example.com')).link, 'https://qwenwork.ai/activate?token=xyz');
  const noSecret = await worker.fetch(new Request('https://worker.test/inbox'), { MAIL: kv() });
  assert.equal(noSecret.status, 503);
  const wrong = await worker.fetch(new Request('https://worker.test/inbox?k=bad'), env);
  assert.equal(wrong.status, 401);
});

test('code lookup ignores CSS colors and requests the code pointer', async () => {
  const { env } = await deliver('Content-Type: text/html\r\n\r\n<style>body { color: #000000; background: #123456; }</style><p style="color:#654321">Your verification code is <strong>908172</strong>.</p>');
  const response = await worker.fetch(new Request('https://worker.test/inbox?k=sec&to=alice%40example.com&kind=code'), env);
  assert.equal((await response.json()).code, '908172');
});
