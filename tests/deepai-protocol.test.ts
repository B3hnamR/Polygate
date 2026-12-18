import { afterAll, beforeAll, expect, test } from 'bun:test';
import { createHash } from 'node:crypto';
import { mkdtempSync, mkdirSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { settings, DEEPAI_ID } from '../backend/state';
import {
  __setExchangeBackoffForTest,
  cancelDeepaiLogin,
  closeDeepaiLogins,
  detectLocalDeepai,
  enrollDeepaiAccount,
  exchangeDeepaiCode,
  generatePkce,
  importLocalDeepaiCredentials,
  startDeepaiLogin,
  submitDeepaiLoginCallback,
} from '../backend/providers/deepai/auth';
import {
  CHECKIN_REFUSED_LOCK_MS,
  availabilityMatrix,
  buildDeepaiHeaders,
  checkInDue,
  deepaiAccounts,
  deepaiLane,
  deepaiState,
  detectLane,
  ensureCheckIn,
  probeAccountTheos,
  resetDeepaiRuntime,
} from '../backend/providers/deepai/pool';
import {
  __resetHostMachineCache,
  fingerprint,
  machineFingerprintFor,
  newMachineUuid,
} from '../backend/providers/deepai/machine';
import { closeDeepaiProofHelpers, proofCallTag, proofCheckIn } from '../backend/providers/deepai/proof';

let mockUpstream: ReturnType<typeof Bun.serve>;
let upstreamOrigin = '';
const hits: { path: string; method: string; headers: Record<string, string>; body: any }[] = [];
let mockBehavior: (req: Request, url: URL, body: any) => Response | Promise<Response> = () => Response.json({});

const saved = {
  providers: settings.providers,
  routes: settings.routes,
  deepai: settings.deepai,
  routeId: settings.routeId,
};

let tmpDir = '';

beforeAll(() => {
  tmpDir = mkdtempSync(path.join(os.tmpdir(), 'polygate-deepai-proto-'));
  __setExchangeBackoffForTest(5);
  mockUpstream = Bun.serve({
    port: 0,
    async fetch(req) {
      const url = new URL(req.url);
      let parsed: any = undefined;
      if (req.method !== 'GET' && req.method !== 'HEAD') {
        const raw = await req.text();
        try { parsed = JSON.parse(raw); } catch { parsed = raw; }
      }
      hits.push({
        path: url.pathname + url.search,
        method: req.method,
        headers: Object.fromEntries(req.headers.entries()),
        body: parsed,
      });
      return mockBehavior(req, url, parsed);
    },
  });
  upstreamOrigin = `http://127.0.0.1:${mockUpstream.port}`;
  settings.routes = [{ id: 'direct', name: 'Direct', kind: 'direct', url: '', enabled: true, models: [] }];
  settings.routeId = 'direct';
  settings.providers = [
    { id: DEEPAI_ID, name: 'DeepAI Code', kind: 'deepai', enabled: true, baseUrl: upstreamOrigin, apiKey: '', models: [], routeId: '' },
  ];
  settings.deepai = { accounts: [], origin: upstreamOrigin, proofMode: 'off' };
});

afterAll(() => {
  closeDeepaiLogins();
  closeDeepaiProofHelpers();
  resetDeepaiRuntime();
  __resetHostMachineCache();
  Object.assign(settings, saved);
  mockUpstream?.stop(true);
  if (tmpDir) rmSync(tmpDir, { recursive: true, force: true });
});

function resetTestState() {
  hits.length = 0;
  resetDeepaiRuntime();
  settings.deepai = { accounts: [], origin: upstreamOrigin, proofMode: 'off' };
}

test('PKCE generator creates 43-char base64url verifier and matching S256 challenge', () => {
  const { verifier, challenge, method } = generatePkce();
  expect(method).toBe('S256');
  expect(verifier.length).toBe(43);
  expect(verifier).toMatch(/^[A-Za-z0-9_-]+$/);
  const expected = createHash('sha256').update(verifier, 'ascii').digest('base64')
    .replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/g, '');
  expect(challenge).toBe(expected);
});

test('OAuth code exchange prefers v2, retries 409/503, falls back immediately on 404, and rejects 401', async () => {
  resetTestState();
  let calls = 0;
  mockBehavior = (_req, url, body) => {
    calls++;
    if (url.pathname === '/deepai_code/desktop_auth/exchange/v2/' && calls === 1) {
      expect(body.code_verifier).toBe('ver-123');
      return new Response('conflict', { status: 409 });
    }
    if (url.pathname === '/deepai_code/desktop_auth/exchange/v2/' && calls === 2) {
      return Response.json({ api_key: 'dak_v2_ok', username: 'alice', is_pro: true });
    }
    return new Response('unexpected', { status: 500 });
  };
  const creds1 = await exchangeDeepaiCode('code-1', 'ver-123');
  expect(creds1).toEqual({ apiKey: 'dak_v2_ok', username: 'alice', isPro: true });
  expect(hits.map(h => h.path)).toEqual([
    '/deepai_code/desktop_auth/exchange/v2/',
    '/deepai_code/desktop_auth/exchange/v2/',
  ]);

  // 404 fallback to legacy exchange/
  hits.length = 0;
  mockBehavior = (_req, url, body) => {
    if (url.pathname === '/deepai_code/desktop_auth/exchange/v2/') return new Response('not found', { status: 404 });
    if (url.pathname === '/deepai_code/desktop_auth/exchange/') {
      expect(body.code).toBe('code-2');
      return Response.json({ api_key: 'dak_legacy', username: 'bob', is_pro: false });
    }
    return new Response('bad', { status: 500 });
  };
  const creds2 = await exchangeDeepaiCode('code-2', 'ver-456');
  expect(creds2).toEqual({ apiKey: 'dak_legacy', username: 'bob', isPro: false });
  expect(hits.map(h => h.path)).toEqual([
    '/deepai_code/desktop_auth/exchange/v2/',
    '/deepai_code/desktop_auth/exchange/',
  ]);

  // 401 is not retried
  hits.length = 0;
  mockBehavior = () => new Response('unauthorized', { status: 401 });
  await expect(exchangeDeepaiCode('code-bad', 'ver-789')).rejects.toThrow(/401/);
  expect(hits.length).toBe(1);
});

test('PKCE loopback callback and manual paste callback enforce single-use and state check', async () => {
  resetTestState();
  mockBehavior = () => Response.json({ api_key: 'dak_oauth_1', username: 'oauth_user', is_pro: false });

  const started = await startDeepaiLogin();
  expect(started.running).toBe(true);
  expect(started.callbackListening).toBe(true);
  const authUrl = new URL(started.authUrl!);
  expect(authUrl.pathname).toBe('/deepai_code/desktop_auth/');
  expect(authUrl.searchParams.get('code_challenge_method')).toBe('S256');
  const state = authUrl.searchParams.get('state')!;
  expect(state).toMatch(/^[0-9a-f]{64}$/);
  expect([...authUrl.searchParams.keys()]).toEqual(['code_challenge', 'code_challenge_method', 'port', 'state']);
  const port = Number(authUrl.searchParams.get('port'));
  expect(port).toBeGreaterThan(0);

  // State mismatch rejected
  const badRes = await fetch(`http://127.0.0.1:${port}/auth-callback?code=abc&state=wrong`);
  expect(badRes.status).toBe(400);

  // Valid loopback callback succeeds and second attempt gets 409
  const okRes = await fetch(`http://127.0.0.1:${port}/auth-callback?code=goodcode&state=${encodeURIComponent(state)}`);
  expect(okRes.status).toBe(200);
  expect(deepaiAccounts().length).toBe(1);
  expect(deepaiAccounts()[0].name).toBe('oauth_user');
  expect(deepaiAccounts()[0].machineId).toBeTruthy();

  await expect(submitDeepaiLoginCallback({ code: 'goodcode', state })).rejects.toThrow(/already/i);

  // Manual paste callback flow
  resetTestState();
  const s2 = await startDeepaiLogin();
  const st2 = new URL(s2.authUrl!).searchParams.get('state')!;
  mockBehavior = () => Response.json({ api_key: 'dak_pasted_2', username: 'pasted_user', is_pro: true });
  const done = await submitDeepaiLoginCallback({
    url: `http://127.0.0.1:49999/auth-callback?code=paste123&state=${encodeURIComponent(st2)}`,
  });
  expect(done.status).toBe('succeeded');
  expect(done.account?.name).toBe('pasted_user');
  cancelDeepaiLogin();
});

test('machine fingerprint normalizes lowercase and assigns isolated UUID per enrolled account', () => {
  resetTestState();
  expect(fingerprint('ABC-123')).toBe(fingerprint('  abc-123  '));
  expect(fingerprint('ABC-123').length).toBe(64);

  const a1 = enrollDeepaiAccount({ apiKey: 'dak_1', name: 'u1', source: 'manual' }).account;
  const a2 = enrollDeepaiAccount({ apiKey: 'dak_2', name: 'u2', source: 'manual' }).account;
  expect(a1.machineId).toBeTruthy();
  expect(a2.machineId).toBeTruthy();
  expect(a1.machineId).not.toBe(a2.machineId);
  expect(machineFingerprintFor(a1)).toBe(fingerprint(a1.machineId!));
  expect(machineFingerprintFor(a1)).not.toBe(machineFingerprintFor(a2));

  const hdrs = buildDeepaiHeaders(a1);
  expect(hdrs['x-deepai-code-machine']).toBe(fingerprint(a1.machineId!));
  expect(hdrs['x-deepai-code-theos']).toBe('9');
  expect(hdrs['user-agent']).toBe('node');
});

test('Theos check-in captures nonce on 200 and 403, follows half-life cadence, locks on check_in_refused, and blocks social_login_required', async () => {
  resetTestState();
  const acct = enrollDeepaiAccount({ apiKey: 'dak_checkin', name: 'ci', source: 'manual' }).account;
  const nonce1 = 'a'.repeat(32);
  const nonce2 = 'b'.repeat(32);

  let round = 0;
  mockBehavior = (_req, url) => {
    expect(url.pathname).toBe('/deepai_code/theos');
    round++;
    if (round === 1) {
      return Response.json({
        enabled: true,
        balance: '42.50',
        granted: '50.00',
        lane_version: 10,
        check_in: { nonce: nonce1, seconds: 600 },
      });
    }
    if (round === 2) {
      return new Response(
        JSON.stringify({ error: { code: 'check_in_refused', message: 'Try again tomorrow' }, check_in: { nonce: nonce2, seconds: 600 } }),
        { status: 403, headers: { 'content-type': 'application/json' } },
      );
    }
    return Response.json({ enabled: true, balance: '42.50' });
  };

  // Round 1: initial check-in captures nonce1
  await ensureCheckIn(acct);
  expect(acct.checkInNonce).toBe(nonce1);
  expect(acct.theos?.balance).toBe('42.50');
  expect(deepaiLane()).toBe('10');

  // Rewind ackedAt to force half-life due
  acct.ackedAt = Date.now() - 400_000;
  acct.checkInAt = Date.now() - 400_000;
  expect(checkInDue(acct)).toBe(true);

  // Round 2: echoes nonce1, gets 403 check_in_refused WITH nonce2 -> still captures nonce2 & ackedAt, locks checkIn for 6h!
  await ensureCheckIn(acct);
  expect(hits[1].headers['x-deepai-code-check-in']).toBe(nonce1);
  expect(hits[1].headers['x-deepai-code-beacon']).toContain('v=0.3.54;');
  expect(acct.checkInNonce).toBe(nonce2);
  expect(acct.ackedNonce).toBe(nonce1);
  expect(acct.checkInLockedUntil!).toBeGreaterThan(Date.now() + CHECKIN_REFUSED_LOCK_MS - 10_000);
  expect(checkInDue(acct)).toBe(false);

  // social_login_required blocks account even under strict=false
  const acct2 = enrollDeepaiAccount({ apiKey: 'dak_social', name: 'soc', source: 'manual' }).account;
  mockBehavior = () => new Response(JSON.stringify({ error: { code: 'social_login_required', message: 'Use Google login' } }), { status: 403 });
  const r2 = await probeAccountTheos(acct2, { strict: false });
  expect(r2.ok).toBe(false);
  expect(acct2.status).toBe('blocked');
});

test('Proof modes off, random, and resident helper work cleanly and fail open on bad output', async () => {
  expect(await proofCheckIn('off', '', { nonce: '', apiKey: 'k', machineFP: 'm', instance: 'i', version: '0.3.54' })).toBe('');
  const rand = await proofCheckIn('random', '', { nonce: '', apiKey: 'k', machineFP: 'm', instance: 'i', version: '0.3.54' });
  expect(rand).toMatch(/^[0-9a-f]{32}$/);
  // Call tag omitted if no 32-hex nonce yet
  expect(await proofCallTag('random', '', { nonce: '', body: '{}' })).toBe('');
  expect(await proofCallTag('random', '', { nonce: 'c'.repeat(32), body: '{"a":1}' })).toMatch(/^[0-9a-f]{32}$/);
  // Relative helper path is refused safely
  expect(await proofCheckIn('helper', 'relative/helper.exe', { nonce: '', apiKey: 'k', machineFP: 'm', instance: 'i', version: '0.3.54' })).toBe('');

  // Compile tiny --attest test binary using Bun so real OS process spawn is verified
  const helperSrc = path.join(tmpDir, 'mock-attest.ts');
  const helperExe = path.join(tmpDir, process.platform === 'win32' ? 'mock-attest.exe' : 'mock-attest');
  writeFileSync(
    helperSrc,
    `import { createInterface } from 'node:readline';
if (!process.argv.includes('--attest')) process.exit(2);
const rl = createInterface({ input: process.stdin, crlfDelay: Infinity });
for await (const line of rl) {
  const obj = JSON.parse(line);
  if (obj.b === 'bad') { console.log('not-hex-zzz'); continue; }
  console.log(String(obj.n || 'deadbeef').padEnd(32, '0').slice(0, 32));
}
`,
  );
  const built = await Bun.build({ entrypoints: [helperSrc], compile: { outfile: helperExe } as any });
  expect(built.success).toBe(true);

  const p1 = await proofCheckIn('helper', helperExe, {
    nonce: '1234567890abcdef1234567890abcdef',
    apiKey: 'dak_secret',
    machineFP: 'fp',
    instance: 'inst',
    version: '0.3.54',
  });
  expect(p1).toBe('1234567890abcdef1234567890abcdef');

  const p2 = await proofCallTag('helper', helperExe, {
    nonce: 'abcdef1234567890abcdef1234567890',
    body: '{"hello":"world"}',
  });
  expect(p2).toBe('abcdef1234567890abcdef1234567890');
  closeDeepaiProofHelpers();
});

test('Desktop credential import reads T3CODE_HOME secrets and explicit path', async () => {
  resetTestState();
  const home = path.join(tmpDir, 't3home');
  const secDir = path.join(home, 'userdata', 'secrets');
  mkdirSync(secDir, { recursive: true });
  const credFile = path.join(secDir, 'deepai-account.bin');
  writeFileSync(credFile, JSON.stringify({ apiKey: 'dak_desktop_99', username: 'desktop_dev', isPro: true }));

  const oldEnv = process.env.T3CODE_HOME;
  process.env.T3CODE_HOME = home;
  try {
    const status = detectLocalDeepai();
    expect(status.found).toBe(true);
    expect(status.username).toBe('desktop_dev');
    expect((status as any).apiKey).toBeUndefined();

    const imported = await importLocalDeepaiCredentials();
    expect(imported.imported).toBe(true);
    expect(imported.account.name).toBe('desktop_dev');
    expect(imported.account.isPro).toBe(true);
    expect(deepaiAccounts().find(a => a.id === imported.account.id)?.apiKey).toBe('dak_desktop_99');

    // Re-importing same key updates rather than duplicating
    const reimp = await importLocalDeepaiCredentials(credFile);
    expect(reimp.imported).toBe(false);
    expect(reimp.updated).toBe(true);
    expect(deepaiAccounts().length).toBe(1);
  } finally {
    if (oldEnv === undefined) delete process.env.T3CODE_HOME;
    else process.env.T3CODE_HOME = oldEnv;
  }
});

test('Lane auto-detection probes candidate lanes and saves the working lane', async () => {
  resetTestState();
  const acct = enrollDeepaiAccount({ apiKey: 'dak_lane', name: 'lane', source: 'manual' }).account;
  mockBehavior = req => {
    const lane = req.headers.get('x-deepai-code-theos');
    if (lane === '10') return Response.json({ models: [] });
    return new Response('upgrade required', { status: 426 });
  };
  const detected = await detectLane(acct);
  expect(detected.lane).toBe('10');
  expect(deepaiState().detectedLane).toBe('10');
  expect(deepaiLane()).toBe('10');
});

test('probeAccountTheos auto-detects and retries when upstream returns HTTP 426 lane_version_unsupported', async () => {
  resetTestState();
  const acct = enrollDeepaiAccount({ apiKey: 'dak_426', name: 'lane426', source: 'manual' }).account;
  mockBehavior = (req, url) => {
    const lane = req.headers.get('x-deepai-code-theos');
    if (lane !== '11') {
      return new Response(
        JSON.stringify({ error: { code: 'lane_version_unsupported', message: 'This version of DeepAI Code is no longer supported. Please update the app.' } }),
        { status: 426, headers: { 'content-type': 'application/json' } },
      );
    }
    if (url.pathname === '/deepai_code/models') return Response.json({ models: [] });
    return Response.json({ enabled: true, balance: '75.00', lane_version: 11 });
  };
  const res = await probeAccountTheos(acct, { strict: true });
  expect(res.ok).toBe(true);
  expect(acct.status).toBe('ok');
  expect(acct.lastError).toBe('');
  expect(acct.theos?.balance).toBe('75.00');
  expect(deepaiLane()).toBe('11');
});

test('availabilityMatrix aggregates availableTheos, totalTheos, totalGranted, and nextRefreshAt accurately', () => {
  resetTestState();
  const a1 = enrollDeepaiAccount({ apiKey: 'dak_sum_1', name: 's1', source: 'manual' }).account;
  const a2 = enrollDeepaiAccount({ apiKey: 'dak_sum_2', name: 's2', source: 'manual' }).account;
  const a3 = enrollDeepaiAccount({ apiKey: 'dak_sum_3', name: 's3', source: 'manual' }).account;
  a1.status = 'ok';
  a1.theos = { enabled: true, balance: '42.5', granted: '100', checkedAt: Date.now(), refreshAt: '2099-01-02T00:00:00Z' };
  a2.status = 'blocked';
  a2.theos = { enabled: true, balance: '30', granted: '50', checkedAt: Date.now(), refreshAt: '2099-01-01T12:00:00Z' };
  a3.enabled = false;
  a3.theos = { enabled: true, balance: '10', granted: '25', checkedAt: Date.now() };

  const matrix = availabilityMatrix(Date.parse('2026-12-09T00:00:00Z'));
  expect(matrix.total).toBe(3);
  expect(matrix.ready).toBe(1);
  expect(matrix.blocked).toBe(1);
  expect(matrix.availableTheos).toBe(42.5);
  expect(matrix.totalTheos).toBe(82.5);
  expect(matrix.totalGranted).toBe(175);
  expect(matrix.knownTheosAccounts).toBe(3);
  expect(matrix.withTheosAccounts).toBe(3);
  expect(matrix.nextRefreshAt).toBe(Date.parse('2099-01-01T12:00:00Z'));
});
