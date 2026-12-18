import { afterAll, afterEach, beforeEach, expect, test } from 'bun:test';
import { createCipheriv, createHash, randomBytes } from 'node:crypto';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';

const { settings, ZAI_ID } = await import('../backend/state');
const {
  acquireZaiAccount,
  affinityKeyFromPayload,
  affinityMap,
  availabilityMatrix,
  capModel,
  EdgeBlockBreaker,
  exportAllAccounts,
  looksLikeEdgeBlock,
  purgeDrainedAccounts,
} = await import('../backend/providers/zai/pool');
const {
  decryptZcodeCredential,
  importBulkAccounts,
  importAccount,
  importLocalZcodeCredentials,
  refreshAccountToken,
  refreshQuota,
  startDeviceLogin,
  getDeviceLoginStatus,
} = await import('../backend/providers/zai/auth');

const jwt = (claims: Record<string, unknown>) =>
  ['e30', Buffer.from(JSON.stringify(claims)).toString('base64url'), 'sig'].join('.');

const encryptEncV1 = (plaintext: string, secret: string) => {
  const key = createHash('sha256').update(secret).digest();
  const iv = randomBytes(12);
  const c = createCipheriv('aes-256-gcm', key, iv);
  const ct = Buffer.concat([c.update(plaintext, 'utf8'), c.final()]);
  return `enc:v1:${iv.toString('base64url')}.${c.getAuthTag().toString('base64url')}.${ct.toString('base64url')}`;
};

const ID1 = '11111111-1111-4111-8111-111111111111';
const ID2 = '22222222-2222-4222-8222-222222222222';
const ID3 = '33333333-3333-4333-8333-333333333333';

const savedZai = settings.zai;
const savedProviders = settings.providers;
const savedRoutes = settings.routes;
const tempDirs: string[] = [];

beforeEach(() => {
  affinityMap.clear();
  settings.routes = [{ id: 'direct', name: 'Direct', kind: 'direct', url: '', enabled: true, models: [] }];
  settings.providers = [{ id: ZAI_ID, name: 'Z.ai (ZCode)', kind: 'zai', enabled: true, baseUrl: 'http://127.0.0.1:9/api/v1', apiKey: '', models: [], routeId: '' }];
  settings.zai = { active: '', accounts: [], poolMode: 'pool', strategy: 'round_robin' };
});

afterEach(() => {
  affinityMap.clear();
});

afterAll(() => {
  settings.zai = savedZai;
  settings.providers = savedProviders;
  settings.routes = savedRoutes;
  for (const d of tempDirs) rmSync(d, { recursive: true, force: true });
});

test('pool selection supports round_robin, drain_first, quota_aware, lru, least_in_flight, and session affinity', async () => {
  settings.zai = {
    active: ID1,
    poolMode: 'pool',
    strategy: 'drain_first',
    accounts: [
      { id: ID1, email: 'a@test', name: 'A', deviceMid: 'd1', token: 't1', expiresAt: 0, enabled: true, addedAt: 1, lastUsed: 30, quotas: { 'GLM-5.4': { remaining: 500, total: 1000, used: 500, resetsAt: 0 } } },
      { id: ID2, email: 'b@test', name: 'B', deviceMid: 'd2', token: 't2', expiresAt: 0, enabled: true, addedAt: 2, lastUsed: 10, quotas: { 'GLM-5.4': { remaining: 100, total: 1000, used: 900, resetsAt: 0 } } },
      { id: ID3, email: 'c@test', name: 'C', deviceMid: 'd3', token: 't3', expiresAt: 0, enabled: true, addedAt: 3, lastUsed: 20, quotas: { 'GLM-5.4': { remaining: 900, total: 1000, used: 100, resetsAt: 0 } } },
    ],
  };

  // drain_first picks lowest remaining (ID2: 100)
  let slot = (await acquireZaiAccount('GLM-5.4'))!;
  expect(slot.account.id).toBe(ID2);
  slot.release();

  // quota_aware picks highest remaining (ID3: 900)
  settings.zai.strategy = 'quota_aware';
  slot = (await acquireZaiAccount('GLM-5.4'))!;
  expect(slot.account.id).toBe(ID3);
  slot.release();

  // lru picks oldest lastUsed (ID1: 30 vs ID2: now vs ID3: now -> ID1)
  settings.zai.strategy = 'lru';
  slot = (await acquireZaiAccount('GLM-5.4'))!;
  expect(slot.account.id).toBe(ID1);
  slot.release();

  // least_in_flight skips busy account
  settings.zai.strategy = 'least_in_flight';
  const held1 = (await acquireZaiAccount('GLM-5.4'))!;
  const held2 = (await acquireZaiAccount('GLM-5.4'))!;
  expect(held1.account.id).not.toBe(held2.account.id);
  held1.release();
  held2.release();

  // affinity sticks to the same account for matching session
  const aKey = affinityKeyFromPayload({ session_id: 'chat-1', messages: [{ role: 'user', content: 'hi' }] }, 'key-1');
  expect(aKey).toHaveLength(32);
  settings.zai.strategy = 'round_robin';
  const first = (await acquireZaiAccount('GLM-5.4', { affinityKey: aKey }))!;
  first.release();
  const second = (await acquireZaiAccount('GLM-5.4', { affinityKey: aKey }))!;
  expect(second.account.id).toBe(first.account.id);
  second.release();

  // capping that model on preferred account rotates to another account
  capModel(first.account, 'GLM-5.4', 60_000, '3012', 'unusual activity');
  const third = (await acquireZaiAccount('GLM-5.4', { affinityKey: aKey }))!;
  expect(third.account.id).not.toBe(first.account.id);
  third.release();
});

test('availabilityMatrix and purgeDrainedAccounts classify and clean up drained accounts', () => {
  const future = Date.now() + 60_000;
  settings.zai = {
    active: ID1,
    poolMode: 'pool',
    accounts: [
      { id: ID1, email: 'ready@test', name: 'Ready', deviceMid: 'd1', token: 't1', expiresAt: 0, enabled: true, addedAt: 1, quotas: { 'GLM-5.4': { remaining: 300, total: 1000, used: 700, resetsAt: future } } },
      { id: ID2, email: 'empty@test', name: 'Empty', deviceMid: 'd2', token: 't2', expiresAt: 0, enabled: true, addedAt: 2, quotas: { 'GLM-5.4': { remaining: 0, total: 1000, used: 1000, resetsAt: 0 } } },
      { id: ID3, email: 'dead@test', name: 'Dead', deviceMid: 'd3', token: 't3', expiresAt: 0, enabled: true, addedAt: 3, problem: 'Z.ai rejected its token.' },
    ],
  };

  const matrix = availabilityMatrix();
  expect(matrix.counts).toEqual({ total: 3, ready: 1, cooling: 0, exhausted: 1, dead: 1 });
  expect(matrix.models['GLM-5.4'].availableOn).toBe(1);
  expect(matrix.models['GLM-5.4'].knownRemaining).toBe(300);

  const purged = purgeDrainedAccounts(false);
  expect(purged.removed).toBe(1);
  expect(settings.zai.accounts.map(a => a.id)).toEqual([ID1, ID3]);
  const bundle = exportAllAccounts();
  expect(bundle.format).toBe('autozcoder-accounts');
  expect(bundle.accounts).toHaveLength(2);
});

test('drained accounts with past window timestamps become exhausted and purgeable', () => {
  const past = Date.now() - 60_000;
  const future = Date.now() + 60_000;
  settings.zai = {
    active: ID1,
    poolMode: 'pool',
    accounts: [
      { id: ID1, email: 'stale@test', name: 'Stale', deviceMid: 'd1', token: 't1', expiresAt: 0, enabled: true, addedAt: 1, quotas: { 'GLM-5.4': { remaining: 0, total: 1000, used: 1000, resetsAt: 0, startsAt: past } } },
      { id: ID2, email: 'waiting@test', name: 'Waiting', deviceMid: 'd2', token: 't2', expiresAt: 0, enabled: true, addedAt: 2, quotas: { 'GLM-5.4': { remaining: 0, total: 1000, used: 1000, resetsAt: future } } },
      { id: ID3, email: 'pending@test', name: 'Pending', deviceMid: 'd3', token: 't3', expiresAt: 0, enabled: true, addedAt: 3, quotas: { 'GLM-5.4': { remaining: 0, total: 0, used: 0, resetsAt: 0, pendingStartsAt: future, pendingRemaining: 500 } } },
    ],
  };
  const purged = purgeDrainedAccounts(false);
  expect(purged.ids).toEqual([ID1]);
  expect(settings.zai.accounts.map(a => a.id)).toEqual([ID2, ID3]);
});

test('EdgeBlockBreaker trips only on HTML edge blocks and clears on success', () => {
  expect(looksLikeEdgeBlock('<html><body>Your client does not have permission to get URL /api</body></html>', 403)).toBe(true);
  expect(looksLikeEdgeBlock('{"error":{"message":"permission denied"}}', 403)).toBe(false);
  const b = new EdgeBlockBreaker();
  expect(b.noteEdgeBlock('{"error":"normal"}', 403)).toBe(false);
  expect(b.isBlocked()).toBe(false);
  expect(b.noteEdgeBlock('<!doctype html><html>Cloudflare Attention Required! | Cloudflare</html>', 403)).toBe(true);
  expect(b.isBlocked()).toBe(true);
  expect(b.check()?.retryInS).toBeGreaterThan(0);
  b.noteSuccess();
  expect(b.isBlocked()).toBe(false);
});

test('decryptZcodeCredential and importLocalZcodeCredentials read encrypted local ZCode snapshots', async () => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'zcode-creds-'));
  tempDirs.push(dir);
  const v2 = path.join(dir, '.zcode', 'v2');
  mkdirSync(v2, { recursive: true });
  const secret = 'test-zcode-secret-123';
  const tok = jwt({ user_id: ID1, exp: Math.floor(Date.now() / 1000) + 3600, client_id: 'client_abc', iss: 'https://api.workos.com/user_management/client_abc' });
  const cred = {
    zcodejwttoken: encryptEncV1(tok, secret),
    'oauth:zai:user_info': encryptEncV1(JSON.stringify({ email: 'local@z.ai', name: 'Local User' }), secret),
    'oauth:zai:refresh_token': encryptEncV1('workos_rt_1', secret),
  };
  writeFileSync(path.join(v2, 'credentials.json'), JSON.stringify(cred));
  writeFileSync(path.join(v2, 'telemetry-state.json'), JSON.stringify({ deviceMid: 'mid-local-1' }));

  expect(decryptZcodeCredential(cred.zcodejwttoken, secret)).toBe(tok);

  const nativeFetch = globalThis.fetch;
  globalThis.fetch = (async () =>
    Response.json({
      code: 0,
      data: {
        plans: [{ user_plan_id: 'p1', name: 'Start Plan', status: 'active', starts_at: 1, ends_at: Math.floor(Date.now() / 1000) + 86400 }],
        balances: [{ user_plan_id: 'p1', show_name: 'GLM-5.4', available_units: 100, total_units: 100, used_units: 0 }],
      },
    })) as unknown as typeof fetch;

  try {
    const res = await importLocalZcodeCredentials(path.join(v2, 'credentials.json'), secret);
    expect(res.imported).toBe(1);
    expect(settings.zai!.accounts[0]).toMatchObject({
      id: ID1,
      email: 'local@z.ai',
      deviceMid: 'mid-local-1',
      refreshToken: 'workos_rt_1',
      clientId: 'client_abc',
      source: 'app',
    });
  } finally {
    globalThis.fetch = nativeFetch;
  }
});

test('refreshAccountToken redeems WorkOS grant and drops spent grants on 401; OAuth login registers account', async () => {
  const tOld = jwt({ user_id: ID1, exp: Math.floor(Date.now() / 1000) + 10, client_id: 'client_1' });
  const tNew = jwt({ user_id: ID1, exp: Math.floor(Date.now() / 1000) + 7200, client_id: 'client_1' });
  const tOauth = jwt({ user_id: ID2, exp: Math.floor(Date.now() / 1000) + 7200, client_id: 'client_2' });

  const workosSrv: ReturnType<typeof Bun.serve> = Bun.serve({
    port: 0,
    hostname: '127.0.0.1',
    async fetch(req): Promise<Response> {
      const url = new URL(req.url);
      if (url.pathname.endsWith('/authenticate')) {
        const body: any = await req.json();
        if (body.refresh_token === 'good_rt') {
          return Response.json({ access_token: tNew, refresh_token: 'rotated_rt' });
        }
        return new Response('invalid_grant', { status: 400 });
      }
      if (url.pathname.endsWith('/oauth/cli/init')) {
        return Response.json({
          code: 0,
          data: { flow_id: 'flow_1', authorize_url: `http://127.0.0.1:${workosSrv.port}/auth`, poll_interval_sec: 1 },
        });
      }
      if (url.pathname.endsWith('/oauth/cli/poll/flow_1')) {
        return Response.json({
          code: 0,
          data: { status: 'ready', token: tOauth, refresh_token: 'rt_oauth', user: { user_id: ID2, email: 'oauth@z.ai', name: 'OAuth' } },
        });
      }
      if (url.pathname.endsWith('/zcode-plan/billing/balance')) {
        return Response.json({ code: 0, data: { plans: [], balances: [] } });
      }
      return new Response('not found', { status: 404 });
    },
  });

  try {
    settings.providers[0].baseUrl = `http://127.0.0.1:${workosSrv.port}/api/v1`;
    const acct = {
      id: ID1,
      email: 'a@z.ai',
      name: 'A',
      deviceMid: 'd1',
      token: tOld,
      expiresAt: Date.now() + 10_000,
      enabled: true,
      addedAt: 1,
      refreshToken: 'good_rt',
      clientId: 'client_1',
      issuer: `http://127.0.0.1:${workosSrv.port}/user_management/client_1`,
    };
    settings.zai!.accounts = [acct];

    const ok = await refreshAccountToken(acct, true);
    expect(ok).toBe(true);
    expect(acct.token).toBe(`workos:${tNew}`);
    expect(acct.refreshToken).toBe('rotated_rt');

    // Spent grant is cleared on 400/401
    acct.refreshToken = 'spent_rt';
    const bad = await refreshAccountToken(acct, true);
    expect(bad).toBe(false);
    expect(acct.refreshToken).toBeUndefined();

    // OAuth device login flow completes and imports account
    const init = await startDeviceLogin();
    expect(init.state).toBe('awaiting_user');
    for (let i = 0; i < 30; i++) {
      if (getDeviceLoginStatus().state === 'done') break;
      await new Promise(r => setTimeout(r, 100));
    }
    expect(getDeviceLoginStatus().state).toBe('done');
    expect(settings.zai!.accounts.some(a => a.id === ID2 && a.source === 'oauth')).toBe(true);

    // Bulk import handles autozcoder-accounts bundle
    const t3 = jwt({ user_id: ID3, exp: Math.floor(Date.now() / 1000) + 3600 });
    const bulk = await importBulkAccounts(JSON.stringify({ format: 'autozcoder-accounts', version: 1, accounts: [{ format: 'autozcoder-account', version: 1, account_id: ID3, access_token: t3 }] }));
    expect(bulk.imported).toBe(1);
  } finally {
    workosSrv.stop(true);
  }
});

test.each([200, 400])('a late refresh response (%i) leaves a newly imported credential intact', async status => {
  const exp = Math.floor(Date.now() / 1000) + 3600;
  const oldToken = jwt({ user_id: ID1, exp, client_id: 'client_1' });
  const importedToken = jwt({ user_id: ID1, exp: exp + 60, client_id: 'client_1' });
  const staleToken = jwt({ user_id: ID1, exp: exp + 120, client_id: 'client_1' });
  const account = { id: ID1, email: '', name: '', deviceMid: 'mid', token: oldToken, expiresAt: exp * 1000,
    enabled: true, addedAt: 1, refreshToken: 'old-grant', clientId: 'client_1', issuer: 'http://127.0.0.1:9/user_management/client_1' };
  settings.zai!.accounts = [account];
  const started = Promise.withResolvers<void>();
  const response = Promise.withResolvers<Response>();
  const nativeFetch = globalThis.fetch;
  globalThis.fetch = (async (url: string) => {
    if (url.endsWith('/authenticate')) { started.resolve(); return response.promise; }
    return Response.json({ code: 0, data: { plans: [], balances: [] } });
  }) as typeof fetch;
  const refresh = refreshAccountToken(account, true);
  try {
    await started.promise;
    await importAccount(JSON.stringify({ format: 'autozcoder-account', version: 1, access_token: importedToken, refresh_token: 'new-grant' }));
    response.resolve(Response.json({ access_token: staleToken, refresh_token: 'stale-grant' }, { status }));
    expect(await refresh).toBe(false);
    expect(account.token).toBe(importedToken);
    expect(account.refreshToken).toBe('new-grant');
  } finally {
    response.resolve(new Response(null, { status: 500 }));
    await refresh;
    globalThis.fetch = nativeFetch;
  }
});

test('quota polling ignores stale responses and preserves unrelated model restrictions', async () => {
  const account = { id: ID1, email: '', name: '', deviceMid: 'mid', token: jwt({ user_id: ID1 }), expiresAt: 0,
    enabled: true, addedAt: 1, quotas: {} as NonNullable<import('../backend/types').ZaiAccount['quotas']>, modelCaps: {} as NonNullable<import('../backend/types').ZaiAccount['modelCaps']> };
  settings.zai!.accounts = [account];
  const model = 'GLM-5.4';
  capModel(account, model, 900_000, 'RATE_LIMITED', 'Temporary restriction');
  const cap = account.modelCaps[model];
  const balance = (remaining: number) => Response.json({ code: 0, data: {
    plans: [{ user_plan_id: 'p1', name: 'Start Plan', status: 'active', starts_at: 1, ends_at: Date.now() / 1000 + 3600 }],
    balances: [{ user_plan_id: 'p1', show_name: model, available_units: remaining, total_units: 100, period_end: Date.now() / 1000 + 60 }],
  } });
  const delayed = Promise.withResolvers<Response>();
  const nativeFetch = globalThis.fetch;
  let calls = 0;
  globalThis.fetch = (async () => ++calls === 1 ? delayed.promise : balance(calls === 2 ? 0 : 10)) as unknown as typeof fetch;
  const stale = refreshQuota(account);
  try {
    await refreshQuota(account);
    expect(account.modelCaps[model]).toEqual(cap);
    await refreshQuota(account);
    delayed.resolve(balance(100));
    await stale;
    expect(account.quotas[model].remaining).toBe(10);
    expect(account.modelCaps[model]).toEqual(cap);
  } finally {
    delayed.resolve(balance(100));
    await stale;
    globalThis.fetch = nativeFetch;
  }
});
