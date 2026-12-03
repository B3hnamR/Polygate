import { afterEach, beforeEach, expect, test } from 'bun:test';
import { settings } from '../backend/state';
import { CaptchaTicketPool, findMintScript } from '../backend/zai-captcha';
import {
  claimBatchStatus,
  claimScheduleConfig,
  claimStartForAccount,
  parseDailyTime,
  startClaimAll,
  stopClaimBatch,
  tickClaimScheduler,
  weekendWindow,
} from '../backend/zai-claims';
import { zaiAccounts } from '../backend/zai-pool';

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
