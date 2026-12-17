import { expect, test } from 'bun:test';
import {
  DEFAULT_TEMPMAIL_LOL_SETTINGS, extractTempMailLolCode, extractTempMailLolLink,
  normalizeTempMailLolSettings, pollTempMailLolVerification, publicTempMailLolSettings,
  sanitizeTempMailLolPrefix, tempMailLolCreateInbox, tempMailLolDeleteInbox,
  tempMailLolFetchEmails, tempMailLolUsage,
} from '../backend/tempmail-lol';

test('normalizeTempMailLolSettings, publicTempMailLolSettings, and sanitizeTempMailLolPrefix', () => {
  expect(normalizeTempMailLolSettings()).toEqual(DEFAULT_TEMPMAIL_LOL_SETTINGS);
  const saved = normalizeTempMailLolSettings({ domain: 'custom.example', community: true }, {
    apiKey: 'tempmail.20260101.secret',
    domain: '',
    community: false,
  });
  expect(saved).toEqual({ apiKey: 'tempmail.20260101.secret', domain: 'custom.example', community: true });
  expect(publicTempMailLolSettings(saved)).toEqual({
    apiKey: '',
    apiKeySet: true,
    domain: 'custom.example',
    community: true,
  });
  expect(sanitizeTempMailLolPrefix('Gregory.Simpson 42!')).toBe('gregory-simpson-42');
});

test('tempMailLolUsage parses quota and handles scoped-key insufficient_scope cleanly', async () => {
  const fullFetch = (async (_url: RequestInfo | URL, init?: RequestInit) => {
    expect(new Headers(init?.headers).get('authorization')).toBe('Bearer tempmail.primary.123');
    return Response.json({
      tier: 'plus',
      inbox_creation: { limit: 1000, used: 12, remaining: 988 },
      inboxes_active: 3,
    });
  }) as unknown as typeof fetch;
  expect(await tempMailLolUsage('tempmail.primary.123', fullFetch)).toEqual({
    tier: 'plus',
    limit: 1000,
    used: 12,
    remaining: 988,
    inboxesActive: 3,
    scopedOnly: false,
  });

  const scopedFetch = (async () => Response.json(
    { error: { code: 'insufficient_scope', message: 'Missing usage:read' } },
    { status: 403 }
  )) as unknown as typeof fetch;
  expect(await tempMailLolUsage('tempmail.sk.abc', scopedFetch)).toEqual({
    tier: 'scoped-key',
    limit: 0,
    used: 0,
    remaining: 0,
    inboxesActive: 0,
    scopedOnly: true,
  });
});

test('tempMailLolCreateInbox, tempMailLolFetchEmails, tempMailLolDeleteInbox, and error scrubbing', async () => {
  const seen: { url: string; method: string; auth: string | null; body?: string }[] = [];
  const fakeFetch = (async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = String(input);
    const headers = new Headers(init?.headers);
    seen.push({ url, method: init?.method || 'GET', auth: headers.get('authorization'), body: typeof init?.body === 'string' ? init.body : undefined });
    if (url.endsWith('/inboxes') && init?.method === 'POST') {
      return Response.json({ address: 'g-simpson@pool.lol', token: 'tok-xyz', expires_at: 1999999999000 }, { status: 201 });
    }
    if (url.includes('/inboxes/tok-xyz/emails')) {
      return Response.json({
        emails: [{ id: 'e1', from: 'noreply@qwenwork.ai', subject: 'Code 918273', body: 'OTP: 918273', date: 100000 }],
        expired: false,
      });
    }
    if (url.endsWith('/inboxes/tok-xyz') && init?.method === 'DELETE') {
      return new Response(null, { status: 204 });
    }
    return new Response('unexpected', { status: 500 });
  }) as unknown as typeof fetch;

  const inbox = await tempMailLolCreateInbox(
    { apiKey: 'tempmail.key.secret99', domain: 'pool.lol', community: true },
    { prefix: 'g.simpson', fetchImpl: fakeFetch }
  );
  expect(inbox).toEqual({ address: 'g-simpson@pool.lol', token: 'tok-xyz', expiresAt: 1999999999000 });
  expect(seen[0].auth).toBe('Bearer tempmail.key.secret99');
  expect(JSON.parse(seen[0].body!)).toEqual({ prefix: 'g-simpson', domain: 'pool.lol', community: true });

  const fetched = await tempMailLolFetchEmails('tok-xyz', { sinceMs: 90000, fetchImpl: fakeFetch });
  expect(fetched.emails).toHaveLength(1);
  expect(seen[1].url).toContain('since=90000');

  await tempMailLolDeleteInbox('tok-xyz', { fetchImpl: fakeFetch });
  expect(seen[2].method).toBe('DELETE');

  const echoSecretErr = (async () => Response.json(
    { error: { code: 'invalid_key', message: 'Bad key tempmail.key.secret99' } },
    { status: 401 }
  )) as unknown as typeof fetch;
  await expect(tempMailLolCreateInbox({ apiKey: 'tempmail.key.secret99' }, { fetchImpl: echoSecretErr }))
    .rejects.toThrow(/Bad key \[redacted\]/);
});

test('extractTempMailLolCode, extractTempMailLolLink, and pollTempMailLolVerification handle HTML + plain emails', async () => {
  const email = {
    subject: 'QwenWork Verification',
    body: '',
    html: '<div><p>Your verification code is <b>314159</b>.</p><a href="https://qwenwork.ai/verify-email?token=lol&amp;u=1">Confirm</a></div>',
    date: 200000,
  };
  expect(extractTempMailLolCode(email)).toBe('314159');
  expect(extractTempMailLolLink(email)).toBe('https://qwenwork.ai/verify-email?token=lol&u=1');

  const fakeFetch = (async () => Response.json({
    emails: [
      { id: '1', subject: 'Welcome', body: 'Hello world', date: 195000 },
      { id: '2', ...email },
    ],
    expired: false,
  })) as unknown as typeof fetch;
  const hit = await pollTempMailLolVerification('tok', { sinceMs: 180000, fetchImpl: fakeFetch });
  expect(hit?.code).toBe('314159');
  expect(hit?.link).toBe('https://qwenwork.ai/verify-email?token=lol&u=1');
});
