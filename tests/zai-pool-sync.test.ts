import { afterAll, afterEach, beforeAll, beforeEach, expect, spyOn, test } from 'bun:test';
import { readFileSync, rmSync } from 'node:fs';
import { homedir } from 'node:os';
import { join, resolve } from 'node:path';
import { preserveTestState } from './setup';
import { settings, stateDir } from '../backend/state';
import type { ZaiAccount } from '../backend/types';
import { acquireSlot, acquireZaiAccount, accountPoolState, availabilityMatrix, capModel, clearQuotaCap, isAccountSuspended, purgeDrainedAccounts, recordAccountError, releaseSlot, suspendedAccount, unavailableReason } from '../backend/providers/zai/pool';
import { zcodeDataDir } from '../backend/providers/zai/paths';
import { AutoGenerateController } from '../backend/providers/zai/autogen';
import { childGatewayOrigin, startGateway } from '../backend/main';
import { publicAccount, refreshQuota } from '../backend/providers/zai/auth';
import * as generator from '../backend/providers/zai/generator';
import * as engine from '../backend/agent-engine';

let restore: () => void;
const MODEL = 'GLM-5.4';
const NOW = Date.now();
const account = (id: string, extra: Partial<ZaiAccount> = {}): ZaiAccount => ({
  id, email: `${id}@example.test`, name: id, token: 'offline-fixture', deviceMid: 'fixture', expiresAt: 0, enabled: true, addedAt: 1,
  quotas: { [MODEL]: { remaining: 100, total: 100, used: 0, resetsAt: 0 } }, ...extra,
});
beforeAll(() => { restore = preserveTestState(); });
beforeEach(() => { settings.zai = { active: '', poolMode: 'pool', accounts: [], maxInFlightPerAccount: 1 }; });
afterEach(() => { for (const a of settings.zai!.accounts) releaseSlot(a.id); });
afterAll(() => { restore(); });

test('only confirmed Start Plan phrases mark an account suspended', () => {
  for (const phrase of ['Your start plan has been disabled for misuse.', 'Account has been suspended for misusing the Start Plan']) {
    expect(suspendedAccount(phrase.toUpperCase())).toBe(true);
    const a = account('confirmed');
    recordAccountError(a, 403, '3012', phrase, MODEL);
    expect(a.problem).toBe(phrase);
    expect(isAccountSuspended(a)).toBe(true);
    clearQuotaCap(a, MODEL);
    a.quotas![MODEL].remaining = 500;
    expect(accountPoolState(a)).toBe('dead');
  }
  for (const value of [undefined, null, {}, 'unusual activity', 'account suspended', 'start plan disabled', 'finish signup failed']) expect(suspendedAccount(value)).toBe(false);
});

test('successful quota polling does not resurrect a confirmed suspended account', async () => {
  const a = account('retired', { problem: 'Start plan has been disabled for misuse' });
  settings.zai!.accounts = [a];
  const fetchSpy = spyOn(globalThis, 'fetch').mockResolvedValue(Response.json({ code: 0, data: {
    plans: [{ user_plan_id: 'p1', name: 'Start Plan', status: 'active', starts_at: 1, ends_at: Date.now() / 1000 + 3600 }],
    balances: [{ user_plan_id: 'p1', show_name: MODEL, available_units: 500, total_units: 500 }],
  } }));
  try {
    await refreshQuota(a);
    expect(a.quotas![MODEL].remaining).toBe(500);
    expect(a.problem).toBe('Start plan has been disabled for misuse');
    expect(accountPoolState(a)).toBe('dead');
  } finally { fetchSpy.mockRestore(); }
});

test('purge removes confirmed suspension regardless of quotas or pending refill, retaining unrelated dead accounts', async () => {
  const retired = account('retired', { problem: 'Start plan has been disabled for misuse', enabled: false });
  const historic = account('historic', { errorHistory: [{ ts: NOW, status: 403, code: '3012', message: 'Account has been suspended for misusing the start plan', model: MODEL }] });
  historic.quotas![MODEL].pendingStartsAt = NOW + 60_000;
  historic.quotas![MODEL].pendingRemaining = 100;
  const waiting = account('waiting');
  waiting.quotas![MODEL].remaining = 0;
  waiting.quotas![MODEL].resetsAt = NOW + 60_000;
  settings.zai!.accounts = [retired, historic, waiting, account('invalid', { problem: 'Token rejected' })];
  settings.zai!.poolMode = 'single';
  settings.zai!.active = retired.id;
  expect(await acquireZaiAccount(MODEL)).toBeUndefined();
  expect(purgeDrainedAccounts().ids).toEqual(['retired', 'historic']);
  expect(settings.zai!.accounts.map(a => a.id)).toEqual(['waiting', 'invalid']);
  expect(settings.zai!.active).toBe('waiting');
});

test('unavailable reasons prioritize eligible busy capacity without mentioning unrelated restrictions', () => {
  const busy = account('busy');
  settings.zai!.accounts = [busy, account('unrelated', { problem: 'Token rejected', cooldownUntil: NOW + 100_000 })];
  acquireSlot(busy.id);
  const reason = unavailableReason(MODEL, NOW);
  expect(reason.status).toBe(503);
  expect(reason.retryAfter).toBe(1);
  expect(reason.message).toContain('max in-flight');
  expect(reason.message).not.toContain('cooling');
  releaseSlot(busy.id);
  expect(unavailableReason(MODEL, NOW).message).toContain('became available');
});

test('unavailable reasons distinguish cooling, capped, no usable, and model ineligible', () => {
  settings.zai!.accounts = [account('cooling', { suspendedUntil: NOW + 15_000 }), account('dead', { problem: 'Token rejected', cooldownUntil: NOW + 1_000 })];
  expect(unavailableReason(MODEL, NOW)).toMatchObject({ status: 503, retryAfter: 15 });
  expect(unavailableReason(MODEL, NOW).message).toContain('cooling');
  settings.zai!.accounts = [account('capped', { modelCaps: { [MODEL]: { code: 'MODEL_CAPPED', message: 'private restriction', releaseAt: NOW + 25_000 } } })];
  expect(unavailableReason(MODEL, NOW)).toMatchObject({ status: 429, retryAfter: 25 });
  expect(unavailableReason(MODEL, NOW).message).toContain('capped');
  expect(unavailableReason(MODEL, NOW).message).not.toContain('private restriction');
  settings.zai!.accounts = [account('dead', { problem: 'Token rejected', cooldownUntil: NOW + 1_000 })];
  expect(unavailableReason(MODEL, NOW).message).toContain('No usable Z.ai account');
  expect(unavailableReason(MODEL, NOW).retryAfter).toBeUndefined();
  settings.zai!.accounts = [account('other-model', { quotas: { 'GLM-5.3-Flash': { remaining: 100, total: 100, used: 0, resetsAt: 0 } }, cooldownUntil: 0 })];
  expect(unavailableReason(MODEL, NOW).message).toContain(`available quota bucket for ${MODEL}`);
});

test('pending grants produce a retry time and single mode ignores unrelated accounts', () => {
  const waiting = account('waiting');
  waiting.quotas![MODEL] = { remaining: 0, total: 0, used: 0, resetsAt: 0, pendingStartsAt: NOW + 30_000, pendingRemaining: 100 };
  settings.zai!.accounts = [waiting];
  expect(unavailableReason(MODEL, NOW)).toMatchObject({ status: 429, retryAfter: 30 });
  settings.zai!.accounts.push(account('ignored', { cooldownUntil: NOW + 1_000 }));
  settings.zai!.poolMode = 'single';
  settings.zai!.active = waiting.id;
  expect(unavailableReason(MODEL, NOW).retryAfter).toBe(30);
  waiting.modelCaps = { [MODEL]: { code: 'RATE_LIMITED', message: 'not currently eligible', releaseAt: NOW + 1_000 } };
  expect(unavailableReason(MODEL, NOW).retryAfter).toBe(30);
  expect(unavailableReason(MODEL, NOW).message).not.toContain('capped');
  settings.zai!.active = '';
  expect(unavailableReason(MODEL, NOW).message).toContain('No active Z.ai account');
});

test('ZCode data paths honor override precedence, whitespace, home expansion and absolute paths', () => {
  const saved = [process.env.ZCODE_HOME, process.env.ZCODE_DATA_BASE_DIR];
  try {
    delete process.env.ZCODE_HOME;
    delete process.env.ZCODE_DATA_BASE_DIR;
    expect(zcodeDataDir()).toBe(join(homedir(), '.zcode'));
    process.env.ZCODE_DATA_BASE_DIR = ' fixture-data ';
    expect(zcodeDataDir()).toBe(join(resolve('fixture-data'), '.zcode'));
    process.env.ZCODE_HOME = ' ~/fixture-home ';
    expect(zcodeDataDir()).toBe(join(homedir(), 'fixture-home'));
    process.env.ZCODE_HOME = '   ';
    process.env.ZCODE_DATA_BASE_DIR = '~/fixture-base';
    expect(zcodeDataDir()).toBe(join(homedir(), 'fixture-base', '.zcode'));
  } finally {
    for (const [i, key] of ['ZCODE_HOME', 'ZCODE_DATA_BASE_DIR'].entries()) {
      if (saved[i] === undefined) delete process.env[key]; else process.env[key] = saved[i];
    }
  }
});

test('finish_signup_failed is counted but does not pause Auto Generate', async () => {
  const journalPath = join(stateDir, 'autogen-pool-sync-fixture.json');
  const controller = new AutoGenerateController({ journalPath, hooks: { preflight: async () => ({ ok: true }), launchAttempt: async attemptId => ({ stop: () => {}, done: Promise.resolve({ attemptId, category: 'finish_signup_failed' }) }) } });
  try {
    await controller.start({ mode: 'attempts', attemptLimit: 1, cooldownSeconds: 0 });
    for (let i = 0; i < 100 && controller.snapshot().status === 'running'; i++) await Bun.sleep(5);
    expect(controller.snapshot().status).toBe('completed');
    expect(controller.snapshot().categories.finish_signup_failed).toBe(1);
  } finally { controller.stop(); rmSync(journalPath, { force: true }); }
});

test('purge never broadly deletes shared generator outputs or route files', () => {
  const source = readFileSync(new URL('../backend/providers/zai/pool.ts', import.meta.url), 'utf8');
  expect(source).not.toMatch(/rmSync|unlinkSync|readdirSync/);
});

test('child origins use connectable wildcard addresses and bracket IPv6', () => {
  expect(childGatewayOrigin('::', 4317)).toBe('http://[::1]:4317');
  expect(childGatewayOrigin('[::]', 4318)).toBe('http://[::1]:4318');
  expect(childGatewayOrigin('0:0:0:0:0:0:0:0', 4317)).toBe('http://[::1]:4317');
  expect(childGatewayOrigin('0.0.0.0', 4317)).toBe('http://127.0.0.1:4317');
  expect(childGatewayOrigin('::1', 4317)).toBe('http://[::1]:4317');
  expect(childGatewayOrigin('127.0.0.1', 4317)).toBe('http://127.0.0.1:4317');
  const source = readFileSync(new URL('../backend/main.ts', import.meta.url), 'utf8');
  expect(source.match(/updateChildOrigins\(current\.host\)/g)).toHaveLength(2);
});

test('IPv6 wildcard gateway advertises reachable child origins to both consumers', async () => {
  const engineSpy = spyOn(engine, 'setEngineGateway');
  const generatorSpy = spyOn(generator, 'setGeneratorGateway');
  const env = { token: process.env.POLYGATE_ADMIN_TOKEN, mode: process.env.POLYGATE_TEST_MODE };
  process.env.POLYGATE_ADMIN_TOKEN = 'ipv6-fixture-only';
  process.env.POLYGATE_TEST_MODE = '1';
  settings.https = undefined;
  settings.warp = { engine: 'disabled', autoStart: false, pool: 1, rotateMinutes: 0, helperPath: '', endpoint: '' };
  let gateway: Awaited<ReturnType<typeof startGateway>> | undefined;
  try {
    gateway = await startGateway(0, '::');
    const origin = `http://[::1]:${gateway.port}`;
    expect(engineSpy).toHaveBeenCalledWith(origin);
    expect(generatorSpy.mock.calls.some(call => call[0] === origin)).toBe(true);
    const response = await fetch(`${origin}/health`);
    expect(response.status).toBe(200);
    expect((await response.json()).ok).toBe(true);
  } finally {
    await gateway?.close();
    engineSpy.mockRestore(); generatorSpy.mockRestore();
    for (const [key, value] of [['POLYGATE_ADMIN_TOKEN', env.token], ['POLYGATE_TEST_MODE', env.mode]]) {
      if (value === undefined) delete process.env[key!]; else process.env[key!] = value;
    }
  }
});

test('local-only account password copy serves uncached private password and rejects forwarded requests', async () => {
  const env = { token: process.env.POLYGATE_ADMIN_TOKEN, mode: process.env.POLYGATE_TEST_MODE };
  process.env.POLYGATE_ADMIN_TOKEN = 'password-fixture-only';
  process.env.POLYGATE_TEST_MODE = '1';
  settings.https = undefined;
  settings.warp = { engine: 'disabled', autoStart: false, pool: 1, rotateMinutes: 0, helperPath: '', endpoint: '' };
  settings.zai!.accounts = [account('pw-acct', { password: 'fixture-password-123' })];
  let gateway: Awaited<ReturnType<typeof startGateway>> | undefined;
  try {
    gateway = await startGateway(0, '127.0.0.1');
    const url = `http://127.0.0.1:${gateway.port}/admin/zai/account/password`;
    const baseHeaders = { 'content-type': 'application/json', authorization: 'Bearer password-fixture-only' };
    const okRes = await fetch(url, { method: 'POST', headers: baseHeaders, body: JSON.stringify({ id: 'pw-acct' }) });
    expect(okRes.status).toBe(200);
    expect(okRes.headers.get('cache-control')).toBe('no-store, private');
    expect(okRes.headers.get('pragma')).toBe('no-cache');
    expect(await okRes.json()).toEqual({ password: 'fixture-password-123' });

    for (const header of ['x-forwarded-for', 'forwarded', 'x-real-ip']) {
      const fwdRes = await fetch(url, {
        method: 'POST',
        headers: { ...baseHeaders, [header]: header === 'forwarded' ? 'for=198.51.100.1' : '198.51.100.1' },
        body: JSON.stringify({ id: 'pw-acct' }),
      });
      expect(fwdRes.status).toBe(403);
    }
  } finally {
    await gateway?.close();
    for (const [key, value] of [['POLYGATE_ADMIN_TOKEN', env.token], ['POLYGATE_TEST_MODE', env.mode]]) {
      if (value === undefined) delete process.env[key!]; else process.env[key!] = value;
    }
  }
});

test('plan-lost accounts are marked dead, shown in availabilityMatrix, purged with includeDead, and revive if plan recovers', async () => {
  const a = account('plan-lost', { quotas: {}, plans: [] });
  const paused = account('manually-paused', { enabled: false, checkedAt: NOW });
  const unchecked = account('unchecked-new', { quotas: {}, plans: [], checkedAt: 0 });
  settings.zai!.accounts = [a, paused, unchecked];

  let emptyPlan = true;
  const fetchSpy = spyOn(globalThis, 'fetch').mockImplementation((async () => Response.json({
    code: 0,
    data: emptyPlan
      ? { plans: [], balances: [] }
      : {
          plans: [{ user_plan_id: 'p1', name: 'Start Plan', status: 'active', starts_at: 1, ends_at: Math.floor(NOW / 1000) + 3600 }],
          balances: [{ user_plan_id: 'p1', show_name: MODEL, available_units: 250, total_units: 500 }],
        },
  })) as unknown as typeof fetch);
  try {
    await refreshQuota(a);
    expect(a.deathReason).toBe('plan_lost');
    expect(accountPoolState(a)).toBe('dead');
    expect(publicAccount(a)).toMatchObject({ state: 'dead', hasPlan: false, deathReason: 'plan_lost' });

    const matrix = availabilityMatrix();
    expect(matrix.ready).toBe(1);
    expect(matrix.dead).toBe(2);
    expect(matrix.counts).toEqual({ total: 3, ready: 1, cooling: 0, exhausted: 0, dead: 2 });

    emptyPlan = false;
    await refreshQuota(a);
    expect(a.deathReason).toBeUndefined();
    expect(accountPoolState(a)).toBe('ready');
    expect(publicAccount(a)).toMatchObject({ state: 'ready', hasPlan: true });

    emptyPlan = true;
    await refreshQuota(a);
    expect(accountPoolState(a)).toBe('dead');

    const purged = purgeDrainedAccounts(true);
    expect(purged.ids).toEqual(['plan-lost']);
    expect(purged.removed).toBe(1);
    expect(purged.unknownStateKept).toBe(1);
    expect(settings.zai!.accounts.map(x => x.id)).toEqual(['manually-paused', 'unchecked-new']);
  } finally {
    fetchSpy.mockRestore();
  }
});

test('failed quota check preserves previous checkedAt and quotas while recording quotaCheckError', async () => {
  const prevCheck = NOW - 60_000;
  const a = account('err-acct', { checkedAt: prevCheck, plans: [{ name: 'Start Plan', status: 'active', endsAt: NOW + 3600_000 }] });
  settings.zai!.accounts = [a];
  const fetchSpy = spyOn(globalThis, 'fetch').mockResolvedValue(new Response('oops', { status: 500 }));
  try {
    await expect(refreshQuota(a)).rejects.toThrow(/answered 500/);
    expect(a.checkedAt).toBe(prevCheck);
    expect(a.quotas![MODEL].remaining).toBe(100);
    expect(publicAccount(a).quotaCheckError).toContain('500');
  } finally {
    fetchSpy.mockRestore();
  }
});

test('availabilityMatrix counts knownAccounts and sums GLM-5.3-Flash and GLM-5.4 remaining and routable tokens', () => {
  const active = account('zai-active', {
    plans: [{ name: 'Start Plan', status: 'active', endsAt: NOW + 3600_000 }],
    quotas: {
      'GLM-5.3-Flash': { remaining: 50000, total: 100000, used: 50000, resetsAt: NOW + 3600_000 },
      'GLM-5.4': { remaining: 25000, total: 50000, used: 25000, resetsAt: NOW + 3600_000 },
    },
  });
  const cooling = account('zai-cool', {
    cooldownUntil: NOW + 60_000,
    plans: [{ name: 'Start Plan', status: 'active', endsAt: NOW + 3600_000 }],
    quotas: {
      'GLM-5.3-Flash': { remaining: 10000, total: 100000, used: 90000, resetsAt: NOW + 3600_000 },
    },
  });
  settings.zai!.accounts = [active, cooling];

  const matrix = availabilityMatrix(NOW);
  expect(matrix.models['GLM-5.3-Flash'].knownAccounts).toBe(2);
  expect(matrix.models['GLM-5.3-Flash'].knownRemaining).toBe(60000);
  expect(matrix.models['GLM-5.3-Flash'].quotaEligibleEstimate).toBe(50000);
  expect(matrix.models['GLM-5.4'].knownAccounts).toBe(1);
  expect(matrix.models['GLM-5.4'].knownRemaining).toBe(25000);
  expect(matrix.models['GLM-5.4'].quotaEligibleEstimate).toBe(25000);
});

test('availabilityMatrix separates per-model quota exhaustion from real blocks', () => {
  const quotaCapped = account('zai-quota-cap', {
    plans: [{ name: 'Start Plan', status: 'active', endsAt: NOW + 3600_000 }],
    quotas: {
      'GLM-5.4': { remaining: 0, total: 3_000_000, used: 3_000_000, resetsAt: NOW + 3600_000 },
      'GLM-5.3-Flash': { remaining: 5_000_000, total: 5_000_000, used: 0, resetsAt: NOW + 3600_000 },
    },
  });
  capModel(quotaCapped, 'GLM-5.4', 60_000, '11113', 'Daily ZCode token quota exhausted', true);

  const realBlocked = account('zai-real-block', {
    plans: [{ name: 'Start Plan', status: 'active', endsAt: NOW + 3600_000 }],
    quotas: {
      'GLM-5.4': { remaining: 3_000_000, total: 3_000_000, used: 0, resetsAt: NOW + 3600_000 },
      'GLM-5.3-Flash': { remaining: 5_000_000, total: 5_000_000, used: 0, resetsAt: NOW + 3600_000 },
    },
  });
  capModel(realBlocked, 'GLM-5.4', 60_000, '3012', 'Account flagged');

  const fullyExhausted = account('zai-full-exhausted', {
    plans: [{ name: 'Start Plan', status: 'active', endsAt: NOW + 3600_000 }],
    quotas: {
      'GLM-5.4': { remaining: 0, total: 3_000_000, used: 3_000_000, resetsAt: 0 },
      'GLM-5.3-Flash': { remaining: 0, total: 5_000_000, used: 5_000_000, resetsAt: 0 },
    },
  });

  settings.zai!.accounts = [quotaCapped, realBlocked, fullyExhausted];
  const matrix = availabilityMatrix(NOW);
  expect(matrix.blocked).toBe(1);
  expect(matrix.quotaLimited).toBe(1);
  expect(matrix.exhausted).toBe(1);
  expect(matrix.models['GLM-5.4'].noCredit).toBe(2);
  expect(matrix.models['GLM-5.4'].capped).toBe(1);
});

test('clearQuotaCap clears message-matched quota caps and childGatewayOrigin supports HTTPS listeners', async () => {
  const { capModel: capFn, clearQuotaCap } = await import('../backend/providers/zai/pool');
  const { childGatewayOrigin } = await import('../backend/main');
  const acct = account('msg-cap');
  capFn(acct, 'GLM-5.4', 60_000, 'custom_err', 'Workspace quota exhausted', true);
  clearQuotaCap(acct, 'GLM-5.4');
  expect(acct.modelCaps?.['GLM-5.4']).toBeUndefined();
  expect(acct.exhausted?.['GLM-5.4']).toBeUndefined();
  expect(childGatewayOrigin('0.0.0.0', 443, true)).toBe('https://127.0.0.1:443');
  expect(childGatewayOrigin('::', 443, true)).toBe('https://[::1]:443');
});
