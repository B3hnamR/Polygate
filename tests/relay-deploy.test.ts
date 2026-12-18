import { afterEach, expect, test } from 'bun:test';
import { deployRelay, inspectVercel, verifyRelay, __zip, __timing } from '../backend/relay-deploy';
import { withRequestCancel } from '../backend/cancel';
import { EventEmitter } from 'node:events';
__timing.poll = 1; __timing.verify = 1;
// The deployers talk to Vercel and Netlify. Each test replaces fetch with a recorder that answers like the platform.
const realFetch = globalThis.fetch; afterEach(() => { globalThis.fetch = realFetch; });
type Call = { url: string; method: string; headers: Headers; body: any };
const API_TOKEN = 'platform-api-token-123456';
const isApi = (url: string) => url.startsWith('https://api.vercel.com/') || url.startsWith('https://api.netlify.com/') || url.startsWith('https://api.cloudflare.com/') || url.startsWith('https://api.deno.com/');
// Names already in use on the platform (a new relay must not take one): the existence check finds these, and nothing else.
let taken: string[] = []; afterEach(() => { taken = []; });
const existenceCheck = (c: Call) => c.method === 'GET' && (/api\.vercel\.com\/v9\/projects\/([^/?]+)/.exec(c.url) || /workers\/scripts\/([^/?]+)$/.exec(c.url) || /api\.deno\.com\/v2\/apps\/([^/?]+)$/.exec(c.url));
function platform(answer: (c: Call) => Response | undefined) {
  const calls: Call[] = [];
  globalThis.fetch = (async (url: any, init: any = {}) => {
    const call = { url: String(url), method: init.method || 'GET', headers: new Headers(init.headers), body: init.body }; calls.push(call);
    const exists = existenceCheck(call); if (exists) return taken.includes(decodeURIComponent(exists[1])) ? Response.json({ id: 'existing' }) : Response.json({ error: 'not found' }, { status: 404 });
    // The relay itself answers the verification request that follows a deployment.
    if (!isApi(call.url) && call.headers.has('x-relay-key')) return Response.json({ data: [] });
    return answer(call) || Response.json({}, { status: 404 });
  }) as any;
  return calls;
}
const ok = (data: any) => Response.json(data);
test('Vercel: deploys the Bun-runtime function to production with the access token as an environment value', async () => {
  const calls = platform(c => c.method === 'POST' ? ok({ id: 'dpl_1', readyState: 'QUEUED' }) : ok({ id: 'dpl_1', readyState: 'READY', alias: ['my-relay-abc123def-team.vercel.app', 'my-relay.vercel.app'], url: 'x.vercel.app' }));
  const r = await deployRelay({ platform: 'vercel', token: API_TOKEN, name: 'my-relay', region: 'iad1' });
  expect(r.url).toBe('https://my-relay.vercel.app'); expect(r.runtime).toBe('bun');
  const body = JSON.parse(String(calls.find(c => c.method === 'POST')!.body)); expect(body.target).toBe('production'); expect(body.env.POLYGATE_RELAY_TOKEN).toBe(r.accessToken);
  expect(body.projectSettings.serverlessFunctionRegion).toBe('iad1'); const config = JSON.parse(body.files.find((f: any) => f.file === 'vercel.json').data); expect(config.bunVersion).toBe('1.x'); expect(config.regions).toEqual(['iad1']);
  expect(body.files.find((f: any) => f.file === 'api/relay.js').data).toContain('x-relay-runtime');
});
test('Vercel: a failed build is reported with its message', async () => {
  platform(c => c.method === 'POST' ? ok({ id: 'dpl_2', readyState: 'QUEUED' }) : ok({ id: 'dpl_2', readyState: 'ERROR', errorMessage: 'Build failed' }));
  await expect(deployRelay({ platform: 'vercel', token: API_TOKEN })).rejects.toThrow('Build failed');
});
test('The platform and the token are validated before anything is sent', async () => {
  const calls = platform(() => undefined);
  await expect(deployRelay({ platform: 'heroku' as any, token: API_TOKEN })).rejects.toThrow('Choose'); await expect(deployRelay({ platform: 'vercel', token: 'x' })).rejects.toThrow('token'); expect(calls.length).toBe(0);
});
test('Vercel: the account plan and its limits are read before deploying', async () => {
  const calls = platform(c => c.url.includes('/v2/teams') ? ok({ teams: [{ id: 'team_1', slug: 'me', billing: { plan: 'hobby' } }] }) : ok({ projects: [{}, {}, {}], pagination: {} }));
  const hobby = await inspectVercel(API_TOKEN);
  expect(hobby).toMatchObject({ plan: 'hobby', team: 'me', projects: 3, projectsMore: false, limits: { regionsPerProject: 1, deploymentsPerDay: 100, projects: 200 } });
  expect(calls[1].url).toContain('teamId=team_1'); expect(calls[0].headers.get('authorization')).toBe('Bearer ' + API_TOKEN);
  platform(c => c.url.includes('/v2/teams') ? ok({ teams: [{ id: 't', slug: 'co', billing: { plan: 'pro' } }] }) : ok({ projects: [], pagination: { next: 1 } }));
  expect(await inspectVercel(API_TOKEN)).toMatchObject({ plan: 'pro', projectsMore: true, limits: { regionsPerProject: 5, projects: null } });
  await expect(inspectVercel('x')).rejects.toThrow('token');
});
test('Netlify: makes the site public, sets the access token before the function exists, uploads a valid zip, and removes the site if a step fails', async () => {
  let fn: Buffer | undefined;
  const calls = platform(c => {
    if (c.url.endsWith('/api/v1/sites') && c.method === 'POST') return ok({ id: 's1', account_id: 'acct', default_domain: 'my-relay.netlify.app' });
    if (c.url.includes('/functions/relay')) { fn = Buffer.from(c.body); return ok({}); }
    if (c.url.endsWith('/sites/s1/deploys') && c.method === 'POST') return ok({ id: 'd1', state: 'uploading', required: ['x'] });
    if (c.url.endsWith('/deploys/d1') && c.method === 'GET') return ok({ id: 'd1', state: 'ready' });
    return ok({});
  });
  const r = await deployRelay({ platform: 'netlify', token: API_TOKEN, name: 'my-relay' });
  expect(r.url).toBe('https://my-relay.netlify.app/.netlify/functions/relay'); expect(r.buffered).toBe(true); expect(r.runtime).toBe('node-bun-ciphers');
  const order = calls.filter(c => isApi(c.url)).map(c => c.method + ' ' + c.url.replace('https://api.netlify.com/api/v1', '').split('?')[0]);
  expect(order.slice(0, 4)).toEqual(['POST /sites', 'PATCH /sites/s1', 'POST /accounts/acct/env', 'POST /sites/s1/deploys']);
  expect(JSON.parse(String(calls.find(c => c.method === 'PATCH')!.body))).toEqual({ sso_login: false });
  expect(JSON.parse(String(calls.find(c => c.url.includes('/env'))!.body))[0].values[0].value).toBe(r.accessToken);
  expect(fn!.readUInt32LE(0)).toBe(0x04034b50); expect(fn!.toString()).toContain('exports.handler');
  const calls2 = platform(c => c.url.endsWith('/api/v1/sites') && c.method === 'POST' ? ok({ id: 's2', account_id: 'acct' }) : c.method === 'DELETE' ? ok({}) : Response.json({ message: 'nope' }, { status: 500 }));
  await expect(deployRelay({ platform: 'netlify', token: API_TOKEN })).rejects.toThrow('nope');
  expect(calls2.some(c => c.method === 'DELETE' && c.url.endsWith('/sites/s2'))).toBe(true);
});
test('The zip writer produces a readable archive with correct checksums', () => {
  const z = __zip({ 'a.js': 'exports.x = 1;\n', 'dir/b.txt': 'héllo' });
  const eocd = z.length - 22; expect(z.readUInt32LE(eocd)).toBe(0x06054b50); expect(z.readUInt16LE(eocd + 10)).toBe(2);
  let off = 0; const names: string[] = [];
  while (z.readUInt32LE(off) === 0x04034b50) { const size = z.readUInt32LE(off + 18), nl = z.readUInt16LE(off + 26), crc = z.readUInt32LE(off + 14); const data = z.subarray(off + 30 + nl, off + 30 + nl + size); expect(Bun.hash.crc32(data) >>> 0).toBe(crc); names.push(z.subarray(off + 30, off + 30 + nl).toString()); off += 30 + nl + size; }
  expect(names).toEqual(['a.js', 'dir/b.txt']); expect(z.readUInt32LE(eocd + 16)).toBe(off);
});
test('Vercel: the Node runtime option leaves out bunVersion, marks the package as a module and reports the Node runtime', async () => {
  const calls = platform(c => c.method === 'POST' ? ok({ id: 'dpl_3', readyState: 'QUEUED' }) : ok({ id: 'dpl_3', readyState: 'READY', alias: ['my-node-relay.vercel.app'], url: 'x.vercel.app' }));
  const r = await deployRelay({ platform: 'vercel', token: API_TOKEN, name: 'my-node-relay', region: 'fra1', runtime: 'node' });
  expect(r.runtime).toBe('node-bun-ciphers'); expect(r.url).toBe('https://my-node-relay.vercel.app');
  const body = JSON.parse(String(calls.find(c => c.method === 'POST')!.body)); const config = JSON.parse(body.files.find((f: any) => f.file === 'vercel.json').data);
  expect(config.bunVersion).toBeUndefined(); expect(config.regions).toEqual(['fra1']); expect(config.functions['api/relay.js'].maxDuration).toBe(300);
  expect(JSON.parse(body.files.find((f: any) => f.file === 'package.json').data).type).toBe('module');
  const bun = platform(c => c.method === 'POST' ? ok({ id: 'dpl_4', readyState: 'QUEUED' }) : ok({ id: 'dpl_4', readyState: 'READY', alias: ['my-bun-relay.vercel.app'], url: 'y.vercel.app' }));
  await deployRelay({ platform: 'vercel', token: API_TOKEN, name: 'my-bun-relay' }); const b = JSON.parse(String(bun.find(c => c.method === 'POST')!.body));
  expect(JSON.parse(b.files.find((f: any) => f.file === 'vercel.json').data).bunVersion).toBe('1.x'); expect(JSON.parse(b.files.find((f: any) => f.file === 'package.json').data).type).toBeUndefined();
});

const ACCOUNT = '0123456789abcdef0123456789abcdef'; const CF = `https://api.cloudflare.com/client/v4/accounts/${ACCOUNT}`;
const cfPlatform = (subdomain: string | null = 'acme', failEnable = false) => platform(c => {
  if (c.url === `${CF}/workers/subdomain`) return ok({ success: true, result: subdomain ? { subdomain } : {} });
  if (c.url.endsWith('/subdomain') && c.method === 'POST') return failEnable ? Response.json({ success: false, errors: [{ message: 'subdomain refused' }] }, { status: 400 }) : ok({ success: true, result: { enabled: true } });
  if (c.method === 'PUT' || c.method === 'DELETE') return ok({ success: true, result: {} });
});
test('Cloudflare: uploads the Worker with the access token as a secret, turns on its workers.dev address and waits until it answers', async () => {
  const calls = cfPlatform();
  const r = await deployRelay({ platform: 'cloudflare', token: API_TOKEN, accountId: ACCOUNT, name: 'my-worker' });
  expect(r.url).toBe('https://my-worker.acme.workers.dev'); expect(r.runtime).toBe('cloudflare-worker'); expect(r.only).toBe('kilo'); expect(r.buffered).toBe(false); expect(r.reachable).toBe(true);
  const put = calls.find(c => c.method === 'PUT')!; expect(put.url).toBe(`${CF}/workers/scripts/my-worker`); expect(put.headers.get('authorization')).toBe('Bearer ' + API_TOKEN);
  const form = put.body as FormData; const meta = JSON.parse(await (form.get('metadata') as Blob).text());
  expect(meta.main_module).toBe('worker.js'); expect(meta.bindings).toEqual([{ type: 'secret_text', name: 'RELAY_TOKEN', text: r.accessToken }]);
  const code = await (form.get('worker.js') as Blob).text(); expect(code).toContain("DEFAULT_HOSTS = '*'"); expect(code).not.toContain(r.accessToken);
  expect(calls.find(c => c.url.endsWith('/workers/scripts/my-worker/subdomain'))!.method).toBe('POST');
  expect(calls.filter(c => !isApi(c.url)).length).toBeGreaterThanOrEqual(4); // the status check has to pass several times in a row
  expect(calls.some(c => c.url.includes(API_TOKEN))).toBe(false);
});
test('Cloudflare: the account ID is checked first and a missing workers.dev address is explained, not created', async () => {
  const calls = cfPlatform(null);
  await expect(deployRelay({ platform: 'cloudflare', token: API_TOKEN, accountId: 'not-an-id' })).rejects.toThrow('Account ID'); expect(calls.length).toBe(0);
  await expect(deployRelay({ platform: 'cloudflare', token: API_TOKEN, accountId: ACCOUNT })).rejects.toThrow('workers.dev address');
  expect(calls.some(c => c.method === 'PUT')).toBe(false);
});
test('Cloudflare: a Worker whose address could not be turned on is removed again, and the token never appears in the error', async () => {
  const calls = cfPlatform('acme', true);
  const error: any = await deployRelay({ platform: 'cloudflare', token: API_TOKEN, accountId: ACCOUNT, name: 'half-made' }).catch(e => e);
  expect(String(error.message)).toContain('subdomain refused'); expect(String(error.message)).not.toContain(API_TOKEN);
  expect(calls.some(c => c.method === 'DELETE' && c.url === `${CF}/workers/scripts/half-made`)).toBe(true);
});

test('a new relay never takes a name already in use: Vercel and Cloudflare refuse it and change nothing', async () => {
  taken = ['my-relay'];
  const vercel = platform(() => ok({ id: 'd1', readyState: 'READY', alias: ['my-relay.vercel.app'] }));
  await expect(deployRelay({ platform: 'vercel', token: API_TOKEN, name: 'my-relay' })).rejects.toThrow('already exists');
  expect(vercel.some(c => c.method !== 'GET')).toBe(false); // nothing was created or deleted
  const cloudflare = platform(c => c.url.endsWith('/workers/subdomain') ? ok({ result: { subdomain: 'acct' } }) : ok({ success: true }));
  await expect(deployRelay({ platform: 'cloudflare', token: API_TOKEN, name: 'my-relay', accountId: 'a'.repeat(32) })).rejects.toThrow('already exists');
  expect(cloudflare.some(c => c.method === 'PUT' || c.method === 'DELETE')).toBe(false); // the existing Worker was neither overwritten nor deleted
});

test('failed existence checks never authorize a new deployment or cleanup', async () => {
  for (const service of ['vercel', 'cloudflare'] as const) for (const status of [401, 403, 429, 500, 503]) {
    const calls: Call[] = [];
    globalThis.fetch = (async (url: any, init: any = {}) => {
      const c = { url: String(url), method: init.method || 'GET', headers: new Headers(init.headers), body: init.body }; calls.push(c);
      if (c.url.endsWith('/workers/subdomain')) return ok({ result: { subdomain: 'fixture' } });
      return Response.json({ error: 'lookup unavailable' }, { status });
    }) as any;
    await expect(deployRelay({ platform: service, token: API_TOKEN, name: 'existing-project', accountId: ACCOUNT })).rejects.toThrow('could not confirm');
    expect(calls.length).toBeGreaterThan(0);
    expect(calls.every(c => c.method === 'GET')).toBe(true);
  }
});

test('an unsuccessful Worker upload does not delete a resource whose ownership is unknown', async () => {
  const calls = platform(c => c.url.endsWith('/workers/subdomain') ? ok({ result: { subdomain: 'fixture' } })
    : c.method === 'PUT' ? Response.json({ errors: [{ message: 'write failed' }] }, { status: 503 }) : ok({}));
  await expect(deployRelay({ platform: 'cloudflare', token: API_TOKEN, accountId: ACCOUNT, name: 'uncertain' })).rejects.toThrow('write failed');
  expect(calls.some(c => c.method === 'PUT')).toBe(true);
  expect(calls.some(c => c.method === 'DELETE')).toBe(false);
});

test('relay verification stops when cancelled during a fetch or between attempts', async () => {
  const previous = __timing.verify;
  try {
    __timing.verify = 30000;
    for (const duringFetch of [true, false]) {
      const res = Object.assign(new EventEmitter(), { writableEnded: false });
      let count = 0, reached!: () => void;
      const first = new Promise<void>(resolve => { reached = resolve; });
      globalThis.fetch = (async (_url: any, init: any) => {
        count++; reached();
        if (!duringFetch) return new Response('', { status: 503 });
        return new Promise((_resolve, reject) => init.signal.addEventListener('abort', () => reject(init.signal.reason), { once: true }));
      }) as any;
      const pending = withRequestCancel(res as any, {} as any, () => verifyRelay('https://fixture.invalid', 'dummy'));
      const settled = pending.then(() => undefined, error => error);
      await first;
      if (!duringFetch) await new Promise(resolve => setTimeout(resolve, 10));
      res.emit('close');
      expect(await settled).toMatchObject({ message: 'Cancelled.' });
      expect(count).toBe(1);
    }
  } finally { __timing.verify = previous; }
});

test('cancelling Worker verification stops retries and cleans up the confirmed upload', async () => {
  const res = Object.assign(new EventEmitter(), { writableEnded: false });
  let pings = 0;
  const calls = cfPlatform();
  const platformFetch = globalThis.fetch;
  globalThis.fetch = (async (url: any, init: any = {}) => {
    if (!isApi(String(url))) { pings++; res.emit('close'); throw new Error('cancelled fixture request'); }
    return platformFetch(url, init);
  }) as any;
  await expect(withRequestCancel(res as any, {} as any, () => deployRelay({ platform: 'cloudflare', token: API_TOKEN, accountId: ACCOUNT, name: 'cancelled-worker' }))).rejects.toThrow('Cancelled');
  expect(pings).toBe(1);
  expect(calls.filter(c => c.method === 'DELETE').map(c => c.url)).toEqual([`${CF}/workers/scripts/cancelled-worker`]);
});

test('cancellation before a deployment response is accepted never deletes an uncertain resource', async () => {
  for (const service of ['vercel', 'cloudflare'] as const) {
    const res = Object.assign(new EventEmitter(), { writableEnded: false });
    const calls = platform(c => {
      if (c.url.endsWith('/workers/subdomain')) return ok({ result: { subdomain: 'fixture' } });
      if (c.method === 'POST' || c.method === 'PUT') {
        res.emit('close');
        throw new Error('upload response lost');
      }
      return ok({});
    });
    await expect(withRequestCancel(res as any, {} as any, () => deployRelay({ platform: service, token: API_TOKEN, accountId: ACCOUNT, name: 'uncertain-upload' }))).rejects.toThrow('Cancelled');
    expect(calls.some(c => c.method === 'POST' || c.method === 'PUT')).toBe(true);
    expect(calls.some(c => c.method === 'DELETE')).toBe(false);
  }
});

test('Deno Deploy: creates the v2 app, bakes access token into main.ts, polls revision, and deletes cleanly', async () => {
  const { removeFromPlatform } = await import('../backend/relay-deploy');
  const calls = platform(c => {
    if (c.url === 'https://api.deno.com/v2/apps' && c.method === 'POST') return ok({ id: 'app_123', slug: 'my-deno-relay' });
    if (c.url === 'https://api.deno.com/v2/apps/app_123/deploy' && c.method === 'POST') return ok({ id: 'rev_1', status: 'queued' });
    if (c.url === 'https://api.deno.com/v2/revisions/rev_1' && c.method === 'GET') return ok({ id: 'rev_1', status: 'succeeded' });
    if (c.method === 'DELETE') return ok({});
  });
  const r = await deployRelay({ platform: 'deno', token: API_TOKEN, accountId: 'my-org.deno.net', name: 'my-deno-relay' });
  expect(r.url).toBe('https://my-deno-relay.my-org.deno.net');
  expect(r.runtime).toBe('deno-deploy');
  expect(r.only).toBe('kilo');
  expect(r.siteId).toBe('app_123');
  expect(r.account).toBe('my-org');
  expect(r.reachable).toBe(true);
  const deployCall = calls.find(c => c.url.endsWith('/deploy'))!;
  const body = JSON.parse(String(deployCall.body));
  expect(body.assets['main.ts'].content).toContain(r.accessToken);
  expect(body.assets['main.ts'].content).toContain('x-relay-runtime');
  await removeFromPlatform({ platform: 'deno', token: API_TOKEN, name: 'my-deno-relay', siteId: 'app_123' });
  expect(calls.some(c => c.method === 'DELETE' && c.url === 'https://api.deno.com/v2/apps/app_123')).toBe(true);
});

test('Deno Deploy: cleans up newly created app if revision build fails', async () => {
  const calls = platform(c => {
    if (c.url === 'https://api.deno.com/v2/apps' && c.method === 'POST') return ok({ id: 'app_bad', slug: 'bad-deno' });
    if (c.url === 'https://api.deno.com/v2/apps/app_bad/deploy' && c.method === 'POST') return ok({ id: 'rev_bad', status: 'failed' });
    if (c.method === 'DELETE') return ok({});
  });
  await expect(deployRelay({ platform: 'deno', token: API_TOKEN, accountId: 'acme', name: 'bad-deno' })).rejects.toThrow('status "failed"');
  expect(calls.some(c => c.method === 'DELETE' && c.url === 'https://api.deno.com/v2/apps/app_bad')).toBe(true);
});
