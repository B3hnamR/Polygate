import { test, expect, beforeAll, afterAll } from 'bun:test';
// State folder and POLYGATE_NO_DISCOVERY come from tests/setup.ts.
process.env.POLYGATE_ADMIN_TOKEN = 'provider-models-secret';
const { startGateway } = await import('../backend/main');
const { settings, models } = await import('../backend/state');
const { discover } = await import('../backend/providers');

// A compatible server that lists four models and wants a key.
let listed = ['alpha', 'beta', 'gamma', 'delta'];
const upstream = Bun.serve({ port: 0, hostname: '127.0.0.1', fetch(req) {
  const url = new URL(req.url);
  if (url.pathname !== '/v1/models') return new Response('not found', { status: 404 });
  if (req.headers.get('authorization') !== 'Bearer upstream-key') return Response.json({ error: 'bad key' }, { status: 401 });
  return Response.json({ data: listed.map(id => ({ id })) });
} });
const baseUrl = `http://127.0.0.1:${upstream.port}/v1`;
let gateway: Awaited<ReturnType<typeof startGateway>>, base = '';
const call = async (p: string, body: unknown) => { const r = await fetch(base + p, { method: 'POST', headers: { authorization: 'Bearer provider-models-secret', 'content-type': 'application/json' }, body: JSON.stringify(body) }); return { status: r.status, body: (await r.json().catch(() => ({}))) as any }; };
const saved = { providers: settings.providers.slice(), keys: settings.keys.slice(), defaultKeyId: settings.defaultKeyId };
// What the provider lists now (a model the server stopped listing is kept as unavailable, which is not what is counted here).
const mine = () => [...models.values()].filter(m => m.providerId === 'picky' && m.state !== 'unavailable').map(m => m.upstreamId).sort();
// The built-in providers read their catalogs from the internet, which tests may not reach: only the fixture is on here.
beforeAll(async () => { settings.providers = settings.providers.map(p => ({ ...p, enabled: false })); gateway = await startGateway(0); base = `http://127.0.0.1:${gateway.port}`; });
afterAll(async () => {
  for (const m of [...models.values()]) if (m.providerId === 'picky') models.delete(m.id);
  settings.providers = saved.providers; settings.keys = saved.keys; settings.defaultKeyId = saved.defaultKeyId;
  await gateway?.close(); upstream.stop(true);
});

test('the models a server lists can be read before the provider is saved, and a wrong key or address says so', async () => {
  const found = await call('/admin/providers/detect', { kind: 'openai', baseUrl, apiKey: 'upstream-key', routeId: 'direct' });
  expect(found.status).toBe(200); expect(found.body.models).toEqual(['alpha', 'beta', 'delta', 'gamma']);
  const refused = await call('/admin/providers/detect', { kind: 'openai', baseUrl, apiKey: 'wrong', routeId: 'direct' });
  expect(refused.status).toBe(502); expect(refused.body.error.message).toContain('Check the API key');
  expect((await call('/admin/providers/detect', { kind: 'openai', baseUrl: baseUrl.replace('/v1', '/nope'), apiKey: 'upstream-key' })).status).toBe(502);
  expect((await call('/admin/providers/detect', { kind: 'opencode', baseUrl, apiKey: '' })).status).toBe(400);
  expect(settings.providers.some(p => p.baseUrl === baseUrl)).toBe(false); // reading the list saves nothing
});

test('only the chosen models are listed; one left out can be added back, and an empty choice means every model', async () => {
  const added = await call('/admin/providers', { kind: 'openai', name: 'Picky', idPrefix: 'picky', baseUrl, apiKey: 'upstream-key', routeId: 'direct', models: [], selected: ['alpha', 'gamma'] });
  expect(added.status).toBe(200); expect(added.body.id).toBe('picky');
  await discover();
  expect(mine()).toEqual(['alpha', 'gamma']);

  // The saved key is used to read the list again while editing (the form holds only dots).
  const again = await call('/admin/providers/detect', { id: 'picky', kind: 'openai', baseUrl, apiKey: '••••••••' });
  expect(again.body.models).toEqual(['alpha', 'beta', 'delta', 'gamma']);
  // The saved key is never sent to another server.
  expect((await call('/admin/providers/detect', { id: 'picky', kind: 'openai', baseUrl: 'http://127.0.0.1:9/v1', apiKey: '••••••••' })).status).toBe(400);

  const p = settings.providers.find(x => x.id === 'picky')!;
  // Add one back and drop one: the dropped model leaves the catalog, it is not kept as "unavailable".
  expect((await call('/admin/providers', { ...p, apiKey: '••••••••', selected: ['alpha', 'beta'] })).status).toBe(200);
  await discover();
  expect(mine()).toEqual(['alpha', 'beta']);
  // A request that says nothing about the choice (the Enabled switch) keeps it.
  expect((await call('/admin/providers', { ...settings.providers.find(x => x.id === 'picky')!, apiKey: '••••••••', selected: undefined })).status).toBe(200);
  expect(settings.providers.find(x => x.id === 'picky')!.selected).toEqual(['alpha', 'beta']);
  // A model typed under Model IDs is listed even though it is not chosen from the server's list.
  expect((await call('/admin/providers', { ...settings.providers.find(x => x.id === 'picky')!, apiKey: '••••••••', models: ['hidden-one'] })).status).toBe(200);
  await discover();
  expect(mine()).toEqual(['alpha', 'beta', 'hidden-one']);
  // Every model again, new ones included.
  expect((await call('/admin/providers', { ...settings.providers.find(x => x.id === 'picky')!, apiKey: '••••••••', models: [], selected: [] })).status).toBe(200);
  expect(settings.providers.find(x => x.id === 'picky')!.selected).toBeUndefined();
  listed = [...listed, 'epsilon'];
  await discover();
  expect(mine()).toEqual(['alpha', 'beta', 'delta', 'epsilon', 'gamma']);
});

test('a key can be created as the default key, and another key can take that over', async () => {
  const first = await call('/admin/keys', { name: 'Editor', models: ['picky/alpha'], rpm: 30, default: true });
  expect(first.status).toBe(200); expect(first.body.key.models).toEqual(['picky/alpha']); expect(first.body.key.rpm).toBe(30);
  expect(settings.defaultKeyId).toBe(first.body.key.id);
  const second = await call('/admin/keys', { name: 'Terminal' });
  expect(settings.defaultKeyId).toBe(first.body.key.id); // creating a key does not move the default by itself
  expect((await call('/admin/keys/update', { id: second.body.key.id, default: true })).status).toBe(200);
  expect(settings.defaultKeyId).toBe(second.body.key.id);
});
