import { expect, test } from 'bun:test';
import {
  DEFAULT_TEMPTF_SETTINGS, extractTempTfCode, extractTempTfLink, normalizeTempTfSettings,
  pollTempTfVerification, tempTfCheckInbox, tempTfNewEmail, tempTfStats,
} from '../backend/temptf';

test('normalizeTempTfSettings keeps valid providers and falls back to defaults', () => {
  expect(normalizeTempTfSettings()).toEqual(DEFAULT_TEMPTF_SETTINGS);
  expect(normalizeTempTfSettings({ providers: ['outlook', 'invalid' as any, 'outlook'], dot: false, plus: true })).toEqual({
    providers: ['outlook'],
    dot: false,
    plus: true,
  });
  expect(normalizeTempTfSettings({ providers: [] }).providers).toEqual(DEFAULT_TEMPTF_SETTINGS.providers);
});

test('tempTfNewEmail, tempTfStats, and tempTfCheckInbox send expected headers/params and handle 429', async () => {
  const calls: { url: string; method: string; headers: Headers; body?: string }[] = [];
  const fakeFetch = (async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = String(input);
    calls.push({ url, method: init?.method || 'GET', headers: new Headers(init?.headers), body: typeof init?.body === 'string' ? init.body : undefined });
    if (url.includes('/account')) return Response.json({ email: 'user+abc123@outlook.com' });
    if (url.includes('/stats')) return Response.json({ totalFormatted: '93.01 quintillion', totalReceived: 9651187, accounts: { outlook: 50, gmail: 4 } });
    if (url.includes('/check')) return Response.json({ data: [{ id: '1', subject: 'Code', body: 'Your code is 482910' }], totalReceived: 9651188 });
    return new Response('not found', { status: 404 });
  }) as unknown as typeof fetch;

  const email = await tempTfNewEmail({ providers: ['outlook', 'gmail'], dot: true, plus: false }, fakeFetch);
  expect(email).toBe('user+abc123@outlook.com');
  expect(calls[0].url).toContain('https://temp.tf/api/account?');
  expect(calls[0].url).toContain('dot=1');
  expect(calls[0].url).toContain('plus=0');
  expect(calls[0].url).toContain('providers=outlook%2Cgmail');
  expect(calls[0].headers.get('origin')).toBe('https://temp.tf');
  expect(calls[0].headers.get('referer')).toBe('https://temp.tf/');

  const stats = await tempTfStats({ providers: ['outlook'] }, fakeFetch);
  expect(stats.totalReceived).toBe(9651187);
  expect(stats.accounts.outlook).toBe(50);

  const inbox = await tempTfCheckInbox('user+abc123@outlook.com', { wait: false, fetchImpl: fakeFetch });
  expect(inbox.totalReceived).toBe(9651188);
  expect(inbox.data[0]?.id).toBe('1');
});

test('tempTfCheckInbox sends JSON body and throws 429 on rate limit', async () => {
  let seenBody = '';
  let seenContentType = '';
  const fakeFetch = (async (_input: RequestInfo | URL, init?: RequestInit) => {
    seenBody = String(init?.body || '');
    seenContentType = new Headers(init?.headers).get('content-type') || '';
    return Response.json({ data: [{ id: 'm1', subject: 'Verify', body: 'Code: 123456' }], totalReceived: 10 });
  }) as unknown as typeof fetch;

  const res = await tempTfCheckInbox('a@outlook.com', { wait: false, fetchImpl: fakeFetch });
  expect(seenContentType).toBe('application/json');
  expect(JSON.parse(seenBody)).toEqual({ email: 'a@outlook.com', wait: false });
  expect(res.data).toHaveLength(1);

  const rateLimited = (async () => new Response('too many', { status: 429, headers: { 'retry-after': '12' } })) as unknown as typeof fetch;
  await expect(tempTfNewEmail(undefined, rateLimited)).rejects.toThrow(/Retry-After: 12s/);
});

test('extractTempTfCode and extractTempTfLink decode HTML and ignore stale timestamps in pollTempTfVerification', async () => {
  const htmlMail = {
    subject: 'QwenWork verification code',
    bodyContentType: 'html',
    body: '<div style="color:#123456"><p>Your verification code is <strong>739104</strong>. Do not share it.</p><a href="https://qwenwork.ai/verify-email?token=abc&amp;x=1">Verify</a></div>',
    date: '2026-12-17T01:00:00Z',
  };
  expect(extractTempTfCode(htmlMail)).toBe('739104');
  expect(extractTempTfLink(htmlMail)).toBe('https://qwenwork.ai/verify-email?token=abc&x=1');

  const now = Date.now();
  const fakeFetch = (async () => Response.json({
    data: [
      { id: 'old', subject: 'Old mail', body: 'Your code is 111111', date: new Date(now - 5 * 60_000).toISOString() },
      { id: 'new', subject: 'Verification code', body: '<p>OTP: <b>654321</b></p>', bodyContentType: 'html', date: new Date(now - 2_000).toISOString() },
    ],
    totalReceived: 2,
  })) as unknown as typeof fetch;

  const hit = await pollTempTfVerification('test@outlook.com', { sinceMs: now - 10_000, fetchImpl: fakeFetch });
  expect(hit?.code).toBe('654321');

  expect(extractTempTfCode({
    subject: 'Verification code',
    body: 'This code expires in 10 minutes: 948271',
  })).toBe('948271');

  const html200 = (async () => new Response('<html>blocked</html>', { status: 200, headers: { 'content-type': 'text/html' } })) as unknown as typeof fetch;
  await expect(tempTfNewEmail(undefined, html200)).rejects.toThrow(/non-JSON response/i);
});
