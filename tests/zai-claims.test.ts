import { afterEach, beforeEach, expect, test } from 'bun:test';
import { readFileSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { settings } from '../backend/state';
import { CaptchaTicketPool, findMintScript } from '../backend/providers/zai/captcha';
import {
  claimBatchStatus,
  claimScheduleConfig,
  claimStartForAccount,
  exchangeChatForZcodeJwt,
  parseDailyTime,
  startClaimAll,
  stopClaimBatch,
  tickClaimScheduler,
  weekendWindow,
} from '../backend/providers/zai/claims';
import { zaiAccounts } from '../backend/providers/zai/pool';
import { generatorOutputDir, persistRotatedGeneratedRow } from '../backend/providers/zai/generator';

const realFetch = globalThis.fetch;

function fakeJwt(payload: Record<string, any>): string {
  const h = Buffer.from(JSON.stringify({ alg: 'HS256', typ: 'JWT' })).toString('base64url');
  const b = Buffer.from(JSON.stringify(payload)).toString('base64url');
  return `${h}.${b}.sig`;
}

beforeEach(() => {
  zaiAccounts().length = 0;
  if (settings.zai?.claimSchedule) delete settings.zai.claimSchedule;
});

afterEach(() => {
  globalThis.fetch = realFetch;
  zaiAccounts().length = 0;
});

test('vendor/captcha-mint/mint.ts exists and CaptchaTicketPool manages single-use TTL tickets', async () => {
  expect(findMintScript()).toContain('mint.ts');

  let clock = 100_000;
  let seq = 0;
  const pool = new CaptchaTicketPool({
    size: 2,
    ttlSeconds: 60,
    now: () => clock,
    mint: async () => ({ param: `verify_${++seq}_${'a'.repeat(24)}`, region: 'sgp', mintedAt: clock }),
  });

  expect(pool.enabled).toBe(true);
  pool.put({ param: 'p_old_' + 'x'.repeat(24), region: 'sgp', mintedAt: 10_000 }); // expired (100k - 10k > 55k)
  expect(pool.take()).toBeNull();

  pool.put({ param: 'p_fresh_' + 'x'.repeat(24), region: 'sgp', mintedAt: clock });
  const got = pool.take();
  expect(got?.param).toStartWith('p_fresh_');
  expect(pool.take()).toBeNull(); // single-use

  const minted = await pool.takeOrMint();
  expect(minted?.param).toStartWith('verify_');
  pool.stop();
});

test('weekendWindow computes Beijing Saturday 00:00 -> Monday 00:00 accurately', () => {
  // 2026-12-05T08:00:00+08:00 is Saturday 08:00 Beijing == 2026-12-05T00:00:00Z
  const sat = Date.UTC(2026, 11, 5, 0, 0, 0);
  const wSat = weekendWindow(sat, 8);
  expect(wSat.active).toBe(true);
  expect(wSat.endsAt - wSat.startsAt).toBe(2 * 86_400_000);

  // Wednesday 2026-12-02T12:00:00Z -> Wednesday 20:00 Beijing (outside weekend)
  const wed = Date.UTC(2026, 11, 2, 12, 0, 0);
  const wWed = weekendWindow(wed, 8);
  expect(wWed.active).toBe(false);
  expect(wWed.nextStartsAt).toBeGreaterThan(wed);
});

test('consent renews a rejected web session and retains the rotated grant', async () => {
  const email = 'renew@example.test';
  const fresh = fakeJwt({ email, aud: 'web', exp: Math.floor(Date.now()/1000)+3600 });
  const account = { id: 'renew', email, name: '', token: fakeJwt({ email }), refreshCookie: 'old-test-grant', deviceMid: 'mid', expiresAt: 0, enabled: true, addedAt: 1 };
  let consent = 0;
  globalThis.fetch = (async (raw: unknown, init: RequestInit) => {
    const path = new URL(String(raw)).pathname;
    if(path.endsWith('/oauth/cli/init'))return Response.json({code:0,data:{flow_id:'renew',authorize_url:'https://chat.z.ai/oauth?state=test&client_id=client-fixture&redirect_uri=https%3A%2F%2Fzcode.z.ai%2Fapp%2Foauth%2Flogin'}});
    if(path.endsWith('/auths/refresh')){
      expect(new Headers(init.headers).get('cookie')).toBe('__Secure-owui_refresh=old-test-grant');
      return Response.json({data:{token:fresh}},{headers:{'set-cookie':'__Secure-owui_refresh=rotated-test-grant; Secure; Path=/api/v1/auths'}});
    }
    if(path.endsWith('/api/oauth/authorize')){
      expect(new Headers(init.headers).get('x-webui-csrf')).toBe('1');
      expect(new URLSearchParams(String(init.body)).get('client_id')).toBe('client-fixture');
      return ++consent===1?Response.json({error:'unauthorized'}):Response.json({redirect_url:'https://zcode.z.ai/app/oauth/login?code=code-abc123&state=test'});
    }
    if(path.endsWith('/oauth/cli/callback/zai'))return Response.json({code:0});
    if(path.endsWith('/oauth/cli/poll/renew'))return Response.json({data:{status:'ready',token:'coding-test-token'}});
    throw new Error('Unexpected fixture URL');
  }) as typeof fetch;
  expect(await exchangeChatForZcodeJwt(account,'direct','')).toBe('coding-test-token');
  expect(account.token).toBe(fresh);
  expect(account.refreshCookie).toBe('rotated-test-grant');
  expect(consent).toBe(2);
});

test('claimStartForAccount runs CLI OAuth exchange, telemetry, preview+marketing merge, captcha claim, and updates account plans', async () => {
  const zjwt = fakeJwt({ user_id: '11111111-1111-4111-8111-111111111111', iss: 'https://zcode.z.ai', exp: Math.floor(Date.now() / 1000) + 3600 });
  const chatJwt = fakeJwt({ user_id: '11111111-1111-4111-8111-111111111111', exp: Math.floor(Date.now() / 1000) + 3600 });

  zaiAccounts().push({
    id: 'acc-1',
    email: 'claim@example.com',
    name: 'claim@example.com',
    token: chatJwt,
    deviceMid: 'mid-1',
    expiresAt: Date.now() + 3600_000,
    addedAt: Date.now(),
    checkedAt: 0,
    enabled: true,
    hasPlan: false,
    plans: [],
    quotas: {},
  });

  const seen: { url: string; headers: Record<string, string>; body?: string }[] = [];
  let claimedBalance = false;

  globalThis.fetch = (async (url: any, init: any = {}) => {
    const u = String(url);
    const headers: Record<string, string> = {};
    new Headers(init.headers).forEach((v, k) => { headers[k.toLowerCase()] = v; });
    seen.push({ url: u, headers, body: init.body ? String(init.body) : undefined });

    if (u.includes('/oauth/cli/init')) {
      return Response.json({
        code: 0,
        data: { flow_id: 'flow_1', poll_token: 'poll_tok', authorize_url: 'https://chat.z.ai/oauth?state=st_1', poll_interval_sec: 0.1 },
      });
    }
    if (u.includes('chat.z.ai/api/oauth/authorize')) {
      return Response.json({ redirect_url: 'https://zcode.z.ai/app/oauth/login?code=code-abc123&state=st_1' });
    }
    if (u.includes('/oauth/cli/callback/zai')) return Response.json({ code: 0 });
    if (u.includes('/oauth/cli/poll/flow_1')) {
      return Response.json({ code: 0, data: { status: 'ready', token: zjwt } });
    }
    if (u.includes('/zcode-plan/billing/balance')) {
      return Response.json({
        code: 0,
        data: {
          plans: claimedBalance ? [{ plan_id: 'zcode-v3-start-plan-0817', status: 'active' }] : [],
          quotas: claimedBalance ? { 'glm-4.7': { remaining: 500000, total: 500000 } } : {},
        },
      });
    }
    if (u.includes('/event/report')) return Response.json({ code: 0 });
    if (u.includes('/zcode-plan/billing/preview')) {
      return Response.json({ code: 0, data: { plans: [{ plan_id: 'zcode-v3-start-plan-0817', name: 'Start Plan' }] } });
    }
    if (u.includes('/marketing/touch')) {
      return Response.json({
        code: 0,
        data: {
          deliveries: [
            {
              campaign_id: 'wknd_1',
              banner: {
                hero: { args: { zcode_plan: { plan_id: 'zcode-weekend-99', name: 'ZCODE WEEKEND BUILD' } } },
                buttons: [{ action: { type: 'claim_zcode_plan', args: { plan_id: 'zcode-weekend-99' } } }],
              },
            },
          ],
        },
      });
    }
    if (u.includes('/zcode-plan/billing/claim')) {
      expect(headers['x-aliyun-captcha-verify-param']).toStartWith('ticket_');
      expect(headers['x-aliyun-captcha-verify-region']).toBe('sgp');
      claimedBalance = true;
      return Response.json({ code: 0, msg: 'ok' });
    }
    return Response.json({ error: 'unexpected ' + u }, { status: 404 });
  }) as any;

  const dry = await claimStartForAccount('acc-1', { dryRun: true, forceDirect: true });
  expect(dry.offers.map(o => o.planId)).toEqual(['zcode-v3-start-plan-0817', 'zcode-weekend-99']);
  expect(dry.claimed).toBe(false);

  const res = await claimStartForAccount('acc-1', {
    forceDirect: true,
    mintCaptcha: async () => ({ param: 'ticket_' + 'z'.repeat(28), region: 'sgp', mintedAt: Date.now() }),
  });
  expect(res.ok).toBe(true);
  expect(res.claimed).toBe(true);
  expect(res.granted).toEqual(['zcode-v3-start-plan-0817', 'zcode-weekend-99']);
  expect(zaiAccounts()[0].hasPlan).toBe(true);
  expect(zaiAccounts()[0].plans?.some(p => p.name === 'zcode-v3-start-plan-0817')).toBe(true);
});

test('batch claim runner and daily ClaimScheduler honor schedule and run once per day', async () => {
  const zjwt = fakeJwt({ user_id: '22222222-2222-4222-8222-222222222222', iss: 'https://zcode.z.ai', exp: Math.floor(Date.now() / 1000) + 3600 });
  zaiAccounts().push({
    id: 'acc-2',
    email: 'sched@example.com',
    name: 'sched@example.com',
    token: zjwt,
    deviceMid: 'mid-2',
    expiresAt: Date.now() + 3600_000,
    addedAt: Date.now(),
    checkedAt: 0,
    enabled: true,
    hasPlan: false,
    plans: [],
    quotas: {},
  });

  globalThis.fetch = (async (url: any) => {
    const u = String(url);
    if (u.includes('/zcode-plan/billing/balance')) return Response.json({ code: 0, data: { plans: [{ plan_id: 'zcode-v3-start-plan-0817', status: 'active' }] } });
    if (u.includes('/event/report')) return Response.json({ code: 0 });
    if (u.includes('/marketing/touch')) return Response.json({ code: 0, data: { deliveries: [] } });
    return Response.json({ code: 0, data: null });
  }) as any;

  expect(parseDailyTime('09:30').formatted).toBe('09:30');
  expect(parseDailyTime('invalid').formatted).toBe('19:02');

  const sched = claimScheduleConfig();
  sched.enabled = true;
  sched.dailyTime = '10:00';
  sched.utcOffsetHours = 0;

  // Before 10:00 UTC -> does not run
  expect(await tickClaimScheduler(Date.UTC(2026, 11, 2, 9, 59))).toBe(false);
  // After 10:00 UTC -> runs once and records lastRunDate
  expect(await tickClaimScheduler(Date.UTC(2026, 11, 2, 10, 5))).toBe(true);
  expect(sched.lastRunDate).toBe('2026-12-02');
  expect(claimBatchStatus().done).toBe(0);
  // Same day -> does not re-run
  expect(await tickClaimScheduler(Date.UTC(2026, 11, 2, 12, 0))).toBe(false);

  // Batch runner with includeAlreadyClaimed handles empty or ready accounts cleanly
  const batch = await startClaimAll({ includeAlreadyClaimed: true, delayMs: 0, forceDirect: true });
  expect(batch.total).toBe(1);
  expect(batch.done).toBe(1);
});

test('a prefixed WorkOS coding token is used directly for claim checks', async () => {
  const token = `workos:${fakeJwt({ iss: 'https://api.workos.com/user_management/client_fixture' })}`;
  zaiAccounts().push({ id: 'workos', email: 'workos@example.test', name: '', token,
    deviceMid: 'mid', expiresAt: 0, enabled: true, addedAt: 1 });
  const requests: string[] = [];
  globalThis.fetch = (async (url: unknown, init: RequestInit) => {
    const path = new URL(String(url)).pathname;
    requests.push(path);
    if (path.endsWith('/billing/balance')) {
      expect(new Headers(init.headers).get('authorization')).toBe(`Bearer ${token}`);
      return Response.json({ code: 0, data: { plans: [{ plan_id: 'zcode-v3-start-plan-0817', status: 'active' }] } });
    }
    return Response.json({ code: 0, data: { deliveries: [] } });
  }) as typeof fetch;
  const result = await claimStartForAccount('workos', { dryRun: true, forceDirect: true });
  expect(result.alreadyClaimed).toBe(true);
  expect(requests[0]).toEndWith('/billing/balance');
  expect(requests.some(path => path.includes('/oauth/'))).toBe(false);
});

test('Stop batch aborts the active balance request and leaves it uncounted', async () => {
  zaiAccounts().push({ id: 'cancel-me', email: 'cancel@example.test', name: 'Cancel', token: fakeJwt({ iss: 'https://zcode.z.ai' }), deviceMid: 'mid', expiresAt: 0, enabled: true, addedAt: 1 });
  let ready!: () => void;
  const started = new Promise<void>(resolve => { ready = resolve; });
  let aborted = false;
  globalThis.fetch = ((_url: unknown, init: RequestInit) => new Promise<Response>((_resolve, reject) => {
    ready();
    init.signal?.addEventListener('abort', () => { aborted = true; reject(init.signal?.reason); }, { once: true });
  })) as any;
  const done = startClaimAll({ includeAlreadyClaimed: true, forceDirect: true, delayMs: 0 });
  await started;
  stopClaimBatch();
  const status = await done;
  expect(aborted).toBe(true);
  expect(status.running).toBe(false);
  expect(status.stopRequested).toBe(true);
  expect(status.done).toBe(0);
  expect(status.failed).toBe(0);
});

test('Stop batch aborts pending account settlement and preserves the recovery record', async () => {
  const email = 'pending-stop@example.test';
  const token = fakeJwt({ email, iss: 'https://zcode.z.ai' });
  const results = join(generatorOutputDir(), 'results');
  const pendingFile = join(results, 'accounts-pending-stop.txt');
  const recoveryFile = join(results, 'startplan_claimed.txt');
  writeFileSync(pendingFile, `${email}:fixture-password:${token}\n`);
  const settlement = Promise.withResolvers<AbortSignal>();
  globalThis.fetch = (async (url: unknown, init: RequestInit) => {
    if (String(url).endsWith('/oauth/cli/init')) {
      const signal = init.signal!;
      settlement.resolve(signal);
      return new Promise<Response>((_, reject) => signal.addEventListener('abort', () => reject(signal.reason), { once: true }));
    }
    if (String(url).includes('/billing/balance')) return Response.json({ code: 0, data: { plans: [{ plan_id: 'zcode-v3-start-plan-0817', status: 'active' }] } });
    return Response.json({ code: 0, data: { deliveries: [] } });
  }) as typeof fetch;
  const done = startClaimAll({ forceDirect: true, delayMs: 0 });
  try {
    const signal = await settlement.promise;
    stopClaimBatch();
    expect(signal.aborted).toBe(true);
    const status = await done;
    expect(status.stopRequested).toBe(true);
    expect(status.done).toBe(0);
    expect(status.batchError).toBe('');
    expect(zaiAccounts()).toHaveLength(0);
    expect(await Bun.file(recoveryFile).text()).toContain(email);
  } finally {
    stopClaimBatch();
    rmSync(pendingFile, { force: true });
    rmSync(recoveryFile, { force: true });
  }
});

test('one failing account completes the scheduled day instead of requeueing the whole batch', async () => {
  // claim_schedule.py:142-155 only leaves the day pending when the BATCH call
  // returns an error. A single account that cannot claim must still finish the
  // day, otherwise every retry window reruns the whole batch until midnight.
  zaiAccounts().push({
    id: 'fail-1', email: 'fail@example.test', name: 'Fail',
    token: fakeJwt({ user_id: '55555555-5555-4555-8555-555555555555', iss: 'https://zcode.z.ai' }),
    deviceMid: 'mid-f', expiresAt: 0, enabled: true, addedAt: 1,
  });

  globalThis.fetch = (async (url: any) => {
    const u = String(url);
    if (u.includes('/zcode-plan/billing/balance')) return Response.json({ code: 0, data: { plans: [] } });
    if (u.includes('/event/report')) return Response.json({ code: 0 });
    if (u.includes('/zcode-plan/billing/preview')) {
      return Response.json({ code: 0, data: { plans: [{ plan_id: 'zcode-v3-start-plan-0817', name: 'Start Plan' }] } });
    }
    if (u.includes('/marketing/touch')) return Response.json({ code: 0, data: { deliveries: [] } });
    // 1005 = quota/limit reached: a per-account terminal failure.
    if (u.includes('/zcode-plan/billing/claim')) return Response.json({ code: 1005, msg: 'limit reached' });
    return Response.json({ code: 0, data: null });
  }) as any;

  const batch = await startClaimAll({
    includeAlreadyClaimed: true, forceDirect: true, delayMs: 0,
    mintCaptcha: async () => null,
  });
  expect(batch.failed).toBe(1);
  expect(batch.lastError).toBeTruthy();
  expect(batch.batchError).toBe('');

  const sched = claimScheduleConfig();
  sched.enabled = true;
  sched.dailyTime = '10:00';
  sched.utcOffsetHours = 0;

  expect(await tickClaimScheduler(Date.UTC(2026, 11, 4, 10, 5))).toBe(true);
  expect(sched.lastRunDate).toBe('2026-12-04');
  // Second window on the same day does nothing, despite the failed account.
  expect(await tickClaimScheduler(Date.UTC(2026, 11, 4, 23, 0))).toBe(false);
});

test('batch proxy mode uses the pinned exit and direct mode explicitly bypasses application proxies', async () => {
  const previous = settings.zai!.generator;
  const proxy = 'http://127.0.0.1:9999';
  settings.zai!.generator = { options: { pinnedProxy: proxy } };
  zaiAccounts().push({ id: 'route-me', email: 'route@example.test', name: 'Route', token: fakeJwt({ iss: 'https://zcode.z.ai' }), deviceMid: 'mid', expiresAt: 0, enabled: true, addedAt: 1 });
  const exits: string[] = [];
  globalThis.fetch = (async (url: unknown, init: any) => {
    exits.push(init.proxy);
    if (String(url).includes('/billing/balance')) return Response.json({ code: 0, data: { plans: [] } });
    if (String(url).includes('/marketing/touch')) return Response.json({ code: 0, data: { deliveries: [] } });
    return Response.json({ code: 0, data: [] });
  }) as any;
  try {
    await startClaimAll({ includeAlreadyClaimed: true, forceDirect: false, dryRun: true, delayMs: 0 });
    expect(exits.length).toBeGreaterThan(0);
    expect(exits.every(exit => exit === proxy)).toBe(true);
    exits.length = 0;
    await startClaimAll({ includeAlreadyClaimed: true, forceDirect: true, dryRun: true, delayMs: 0 });
    expect(exits.length).toBeGreaterThan(0);
    expect(exits.every(exit => exit === '')).toBe(true);
  } finally { settings.zai!.generator = previous; }
});

test('renewing a pooled account updates chatToken and refreshCookie without overwriting coding token', async () => {
  const email = 'pooled-renew@example.test';
  const codingToken = fakeJwt({ user_id: '55555555-5555-4555-8555-555555555555', iss: 'https://zcode.z.ai', exp: Math.floor(Date.now() / 1000) + 7200 });
  const oldChat = fakeJwt({ email, aud: 'web', exp: Math.floor(Date.now() / 1000) + 60 });
  const freshChat = fakeJwt({ email, aud: 'web', exp: Math.floor(Date.now() / 1000) + 3600 });
  const account = {
    id: '55555555-5555-4555-8555-555555555555',
    email,
    name: email,
    token: codingToken,
    chatToken: oldChat,
    refreshCookie: 'old-pool-grant',
    deviceMid: 'mid-pool',
    expiresAt: 0,
    enabled: true,
    addedAt: 1,
  };
  zaiAccounts().push(account);
  let consent = 0;
  globalThis.fetch = (async (raw: unknown, init: RequestInit) => {
    const path = new URL(String(raw)).pathname;
    if (path.endsWith('/oauth/cli/init')) return Response.json({ code: 0, data: { flow_id: 'pooled', authorize_url: 'https://chat.z.ai/oauth?state=st' } });
    if (path.endsWith('/auths/refresh')) {
      expect(new Headers(init.headers).get('authorization')).toBe(`Bearer ${oldChat}`);
      expect(new Headers(init.headers).get('cookie')).toBe('__Secure-owui_refresh=old-pool-grant');
      return Response.json({ data: { token: freshChat } }, { headers: { 'set-cookie': '__Secure-owui_refresh=rotated-pool-grant; Secure; Path=/api/v1/auths' } });
    }
    if (path.endsWith('/api/oauth/authorize')) {
      return ++consent === 1
        ? Response.json({ error: 'unauthorized' })
        : Response.json({ redirect_url: 'https://zcode.z.ai/app/oauth/login?code=code-deadbeef&state=st' });
    }
    if (path.endsWith('/oauth/cli/callback/zai')) return Response.json({ code: 0 });
    if (path.endsWith('/oauth/cli/poll/pooled')) return Response.json({ data: { status: 'ready', token: codingToken } });
    throw new Error(`Unexpected fixture URL: ${path}`);
  }) as typeof fetch;

  expect(await exchangeChatForZcodeJwt(account, 'direct', '')).toBe(codingToken);
  expect(account.token).toBe(codingToken);
  expect(account.chatToken).toBe(freshChat);
  expect(account.refreshCookie).toBe('rotated-pool-grant');
});

test('persistRotatedGeneratedRow updates only matching rows, preserves CRLF, and skips unrelated files', () => {
  const resultsDir = join(generatorOutputDir(), 'results');
  const target = join(resultsDir, 'accounts-rotate-target.txt');
  const unrelated = join(resultsDir, 'accounts-unrelated.txt');
  const t1 = fakeJwt({ email: 'a@example.test', jti: 'old' });
  const t2 = fakeJwt({ email: 'a@example.test', jti: 'new' });
  const other = fakeJwt({ email: 'b@example.test', jti: 'other' });
  writeFileSync(target, `a@example.test:pw1:grant1:${t1}\r\nb@example.test:pw2:grant2:${other}\r\n`);
  writeFileSync(unrelated, `b@example.test:pw2:grant2:${other}\r\n`);
  const beforeUnrelatedMtime = statSync(unrelated).mtimeMs;
  try {
    persistRotatedGeneratedRow('a@example.test', { token: t1, refreshCookie: 'grant1' }, { token: t2, refreshCookie: 'grant2-rot' });
    expect(readFileSync(target, 'utf8')).toBe(`a@example.test:pw1:grant2-rot:${t2}\r\nb@example.test:pw2:grant2:${other}\r\n`);
    expect(readFileSync(unrelated, 'utf8')).toBe(`b@example.test:pw2:grant2:${other}\r\n`);
    expect(statSync(unrelated).mtimeMs).toBe(beforeUnrelatedMtime);
  } finally {
    rmSync(target, { force: true });
    rmSync(unrelated, { force: true });
  }
});
