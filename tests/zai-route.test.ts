import { test, expect, afterAll } from 'bun:test';
// State folder comes from tests/setup.ts.
const { settings } = await import('../backend/state');
const { routeForProvider, routeAfter, exhaustedRouteAfter, steadyExit } = await import('../backend/transport');
const { balance, zaiChat, timing, ZAI_ID } = await import('../backend/providers/zai/provider');
const { startGateway } = await import('../backend/main');

const route = (id: string, kind: string, extra: any = {}) => ({ id, name: id, kind, url: extra.url ?? (kind === 'proxy' ? 'http://127.0.0.1:9' : 'https://relay.example.test'), enabled: true, models: [], ...extra }) as any;
const zai = (routes?: any) => ({ id: ZAI_ID, name: 'Z.ai (ZCode)', kind: 'zai', enabled: true, baseUrl: '', apiKey: '', models: [], routeId: '', ...(routes ? { routes } : {}) }) as any;
const savedRoutes = settings.routes, savedProviders = settings.providers, savedZai = settings.zai;
const direct = route('direct', 'direct', { url: '' });
const setUp = (...extra: any[]) => { settings.routes = [direct, route('mine', 'proxy'), route('iad1', 'relay'), route('proxy-pool', 'proxy'), route('warp', 'warp', { url: '' }), ...extra]; };
afterAll(() => { settings.routes = savedRoutes; settings.providers = savedProviders; settings.zai = savedZai; });

test('default pooled mode unlocks relays, proxy-pool, warp, and multi-route failover for Z.ai', async () => {
  const saved = process.env.POLYGATE_ADMIN_TOKEN;
  process.env.POLYGATE_ADMIN_TOKEN = 'zai-route-secret';
  const gateway = await startGateway(0);
  const post = (routes: any) => fetch(`http://127.0.0.1:${gateway.port}/admin/providers`, {
    method: 'POST',
    headers: { authorization: 'Bearer zai-route-secret', 'content-type': 'application/json' },
    body: JSON.stringify({ ...zai(), routes }),
  });
  try {
    setUp();
    settings.providers = [zai()];
    settings.zai = { active: '', accounts: [], poolMode: 'pool' };
    for (const id of ['iad1', 'proxy-pool', 'warp']) {
      expect((await post({ ids: [id] })).status).toBe(200);
    }
    expect((await post({ ids: ['mine', 'iad1'] })).status).toBe(200);
    const p = zai({ ids: ['mine', 'iad1'] });
    expect(routeForProvider(p, 'm').id).toBe('mine');
    expect(routeAfter(p, settings.routes[1])?.id).toBe('iad1');
  } finally {
    await gateway.close();
    settings.providers = savedProviders;
    settings.zai = savedZai;
    if (saved === undefined) delete process.env.POLYGATE_ADMIN_TOKEN;
    else process.env.POLYGATE_ADMIN_TOKEN = saved;
  }
});

test('single steady mode restricts Z.ai to Direct or a single user proxy', async () => {
  setUp();
  settings.zai = { active: 'test-zai', accounts: [], poolMode: 'single' };
  const yes = settings.routes.filter(steadyExit).map(r => r.id);
  expect(yes).toEqual(['direct', 'mine']);
  expect(steadyExit(route('list', 'proxy', { poolUrls: ['http://127.0.0.1:1'] }))).toBe(false);
  expect(routeForProvider(zai(), 'm').id).toBe('direct');
  const p = zai({ ids: ['mine'] });
  expect(routeForProvider(p, 'm').id).toBe('mine');
  expect(routeAfter(p, settings.routes[1])).toBeUndefined();
  expect(exhaustedRouteAfter(p, settings.routes[1])).toBeUndefined();
  expect(() => routeForProvider(zai({ ids: ['mine'], paused: ['mine'] }), 'm')).toThrow(/is paused/);
  settings.routes = settings.routes.map(r => r.id === 'mine' ? { ...r, enabled: false } : r);
  expect(() => routeForProvider(zai({ ids: ['mine'] }), 'm')).toThrow(/switched off/);
  for (const routes of [[], [route('direct', 'direct', { enabled: false })], [route('direct', 'relay')], [route('direct', 'proxy')]]) {
    settings.routes = routes;
    expect(() => routeForProvider(zai(), 'm')).toThrow();
  }
});

test('chat and billing fail before dispatch when routes are absent or disabled', async () => {
  const nativeFetch = globalThis.fetch;
  let calls = 0;
  const p = zai();
  const m = { upstreamId: 'GLM-5.4' } as any;
  try {
    settings.zai = { active: 'test-zai', poolMode: 'pool', accounts: [{ id: 'test-zai', enabled: true, token: 'test-token', deviceMid: 'test-device', expiresAt: 0, email: '', name: '', addedAt: 0 }] };
    globalThis.fetch = (async () => { calls++; throw new Error('unexpected dispatch'); }) as unknown as typeof fetch;
    for (const routes of [[], [route('direct', 'direct', { enabled: false })]]) {
      settings.routes = routes;
      settings.providers = [p];
      await expect(zaiChat(p, m, { messages: [{ role: 'user', content: 'hello' }] }, new AbortController().signal)).rejects.toMatchObject({ type: 'route_unavailable' });
      await expect(balance('token', 'device')).rejects.toThrow();
    }
    setUp();
    settings.providers = [];
    await expect(balance('token', 'device')).rejects.toThrow();
    expect(calls).toBe(0);
  } finally {
    globalThis.fetch = nativeFetch;
    settings.zai = savedZai;
    settings.providers = savedProviders;
    setUp();
  }
});

test('chat rechecks route after overload wait and does not dispatch after it is switched off', async () => {
  const nativeFetch = globalThis.fetch, wait = timing.wait;
  let calls = 0;
  try {
    setUp();
    settings.providers = [zai()];
    settings.zai = { active: 'test-zai', poolMode: 'pool', accounts: [{ id: 'test-zai', enabled: true, token: 'test-token', deviceMid: 'test-device', expiresAt: 0, email: '', name: '', addedAt: 0 }] };
    globalThis.fetch = (async () => { calls++; return Response.json({ error: { type: 'overloaded_error' } }, { status: 529 }); }) as unknown as typeof fetch;
    timing.wait = async () => { settings.routes = settings.routes.map(r => ({ ...r, enabled: false })); };
    await expect(zaiChat(settings.providers[0], { upstreamId: 'GLM-5.4' } as any, { messages: [{ role: 'user', content: 'hello' }] }, new AbortController().signal)).rejects.toMatchObject({ type: 'route_unavailable' });
    expect(calls).toBe(1);
  } finally {
    globalThis.fetch = nativeFetch;
    settings.zai = savedZai;
    timing.wait = wait;
    settings.providers = savedProviders;
    setUp();
  }
});

test('billing requests leave through the chosen proxy', async () => {
  const seen: string[] = [];
  const proxy = Bun.serve({ port: 0, hostname: '127.0.0.1', fetch(req) { seen.push(req.url); return Response.json({ code: 0, data: { plans: [], quotas: [] } }); } });
  try {
    setUp(route('local-proxy', 'proxy', { url: `http://127.0.0.1:${proxy.port}` }));
    settings.providers = [zai({ ids: ['local-proxy'] })];
    await balance('token', 'device', 'http://127.0.0.2:9/api/v1').catch(() => {});
    expect(seen.some(u => u.startsWith('http://127.0.0.2:9/api/v1/'))).toBe(true);
  } finally {
    proxy.stop(true);
    settings.providers = savedProviders;
  }
});
