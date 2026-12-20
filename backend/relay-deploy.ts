import { randomBytes, createHash } from 'node:crypto';
import { GatewayError } from './queue';
import { cancellable, isCancelled, cancelledError, stopIfCancelled, afterCancel, requestSignal } from './cancel';
import { setTimeout as delay } from 'node:timers/promises';
import { selectedFetch } from './routing/selected-fetch';
import { relayDeploySender, type ZaiMailMultipartPart } from './providers/native-transport';
import vercelModule from '../relays/vercel-bun/api/relay.js' with { type: 'text' };
import netlifyModule from '../relays/netlify-relay.js' with { type: 'text' };
import cloudflareModule from '../relays/cloudflare-worker.js' with { type: 'text' };
import denoModule from '../relays/deno-relay.js' with { type: 'text' };
// One-click relay deployment. The platform API token is used for this call only: it is never written to settings, logs or the saved route.
// The relay's own access token is generated here, stored as a secret on the platform, and returned once to be saved in the Polygate route.
// A relay is the TLS client OpenCode Free sees, and the Free tier accepts a client only if its handshake lists Bun's 17 cipher suites in Bun's order
//. Vercel runs the relay on Bun. Netlify runs it on Node with that cipher list. Cloudflare Workers and Deno Deploy
// give a function no control over the cipher list, and OpenCode Free refused a Cloudflare Worker, so Polygate never sends OpenCode Free through a Worker relay (Kilo does not check the handshake, and any other provider is fine).
const sources = { vercel: vercelModule as unknown as string, netlify: netlifyModule as unknown as string, cloudflare: cloudflareModule as unknown as string, deno: denoModule as unknown as string };
export type Platform = 'vercel' | 'netlify' | 'cloudflare' | 'deno';
// runtime (Vercel only): 'bun' (default) or 'node' (the same relay with Bun's cipher list set explicitly).
// accountId (Cloudflare/Deno): the Cloudflare Account ID or Deno organization domain/slug.
// update: redeploys the relay Polygate made earlier under the same name and access token (siteId: the Netlify site or Deno app ID, when known).
export type DeployInput = { platform: Platform; token: string; name?: string; region?: string; teamId?: string; runtime?: 'bun' | 'node'; accountId?: string; update?: { access: string; siteId?: string } };
export type DeployResult = { platform: Platform; name: string; url: string; accessToken: string; buffered: boolean; runtime: 'bun' | 'node-bun-ciphers' | 'cloudflare-worker' | 'deno-deploy'; region?: string; only?: 'kilo'; siteId?: string; account?: string; reachable: boolean; status: number; detail: string };
export const PLATFORMS: Platform[] = ['vercel', 'netlify', 'cloudflare', 'deno'];
const fail = (message: string, status = 502) => new GatewayError(message, status, 'deploy_failed');
const slug = (value: string | undefined, fallback: string) => { const s = String(value || '').toLowerCase().replace(/[^a-z0-9-]+/g, '-').replace(/^-+|-+$/g, '').slice(0, 40); return s || fallback + '-' + randomBytes(2).toString('hex'); };
// An update must reach the project, site or Worker that exists: its name is used as it is, never shortened or replaced by a generated one (that would create a second one).
const named = (i: DeployInput, fallback: string) => {
  if (!i.update) return slug(i.name, fallback);
  if (!/^[a-z0-9][a-z0-9-]{0,62}$/.test(String(i.name || ''))) throw new GatewayError('This relay has no usable platform name, so it cannot be updated. Deploy a new one instead.', 400);
  return String(i.name);
};
const accessToken = () => randomBytes(24).toString('base64url');
const sleep = async (ms: number) => { stopIfCancelled(); await delay(ms, undefined, { signal: requestSignal() }).catch(e => { stopIfCancelled(); throw e; }); };
// Waits between status checks; tests shorten them.
export const __timing = { poll: 2000, verify: 2500 };
// What a platform said went wrong, without echoing a secret back to the dashboard.
function reason(data: any, text: string, secrets: string[]) {
  const found = data?.errors?.[0]?.message || data?.error?.message || (typeof data?.error === 'string' ? data.error : '') || data?.message || (Array.isArray(data?.errors) && typeof data.errors[0] === 'string' ? data.errors[0] : '') || text;
  return secrets.filter(Boolean).reduce((s, x) => s.split(x).join('***'), String(found)).replace(/\s+/g, ' ').slice(0, 300);
}
function sendRelayHttp(url: string, init: RequestInit, op: 'platformApi' | 'relayVerify', multipart?: ZaiMailMultipartPart[]) {
  const headers = Object.fromEntries(new Headers(init.headers));
  const method = (init.method || 'GET').toUpperCase();
  const bodyStr = !multipart && typeof init.body === 'string' ? init.body : undefined;
  const bodyBase64 = !multipart && init.body instanceof Uint8Array ? Buffer.from(init.body).toString('base64') : undefined;
  const sender = relayDeploySender(url, op, {
    method,
    headers,
    ...(bodyStr !== undefined ? { body: bodyStr } : {}),
    ...(bodyBase64 !== undefined ? { bodyBase64 } : {}),
    ...(multipart ? { multipart } : {}),
  });
  let body = init.body;
  if (!sender && multipart) {
    const form = new FormData();
    for (const part of multipart) {
      const blob = new Blob([part.value], { type: part.contentType || 'application/octet-stream' });
      if (part.filename) form.append(part.name, blob, part.filename);
      else form.append(part.name, blob);
    }
    body = form;
  }
  return selectedFetch(url, { ...init, body }, sender);
}
async function api(label: string, url: string, init: RequestInit, secrets: string[], okStatuses: number[] = [], multipart?: ZaiMailMultipartPart[]): Promise<any> {
  const r = await sendRelayHttp(url, { ...init, signal: cancellable(90000) }, 'platformApi', multipart).catch(e => { if (isCancelled()) throw cancelledError(); throw fail(`${label} could not be reached: ${reason(undefined, String(e?.message || e), secrets)}`); });
  const text = await r.text(); let data: any; try { data = JSON.parse(text); } catch { data = undefined; }
  if (!r.ok && !okStatuses.includes(r.status)) throw fail(`${label} refused the request (HTTP ${r.status}${r.status === 401 || r.status === 403 ? ', check the token and its permissions' : ''}): ${reason(data, text, secrets)}`, r.status === 401 || r.status === 403 ? 400 : 502);
  return data ?? {};
}
const json = (token: string, extra: Record<string, string> = {}) => ({ authorization: 'Bearer ' + token, 'content-type': 'application/json', ...extra });
// A store-only zip, enough for one function file; no dependency needed.
export function __zip(files: Record<string, string>) {
  const parts: Buffer[] = []; const central: Buffer[] = []; let offset = 0;
  for (const [name, content] of Object.entries(files)) {
    const nameBuf = Buffer.from(name); const data = Buffer.from(content); const crc = Bun.hash.crc32(data) >>> 0;
    const local = Buffer.alloc(30); local.writeUInt32LE(0x04034b50, 0); local.writeUInt16LE(20, 4); local.writeUInt16LE(0x0800, 6); local.writeUInt16LE(0, 8); local.writeUInt16LE(0, 10); local.writeUInt16LE(0x21, 12); local.writeUInt32LE(crc, 14); local.writeUInt32LE(data.length, 18); local.writeUInt32LE(data.length, 22); local.writeUInt16LE(nameBuf.length, 26);
    const dir = Buffer.alloc(46); dir.writeUInt32LE(0x02014b50, 0); dir.writeUInt16LE(20, 4); dir.writeUInt16LE(20, 6); dir.writeUInt16LE(0x0800, 8); dir.writeUInt16LE(0x21, 14); dir.writeUInt32LE(crc, 16); dir.writeUInt32LE(data.length, 20); dir.writeUInt32LE(data.length, 24); dir.writeUInt16LE(nameBuf.length, 28); dir.writeUInt32LE(offset, 42);
    parts.push(local, nameBuf, data); central.push(dir, nameBuf); offset += 30 + nameBuf.length + data.length;
  }
  const dirBuf = Buffer.concat(central); const end = Buffer.alloc(22); end.writeUInt32LE(0x06054b50, 0); end.writeUInt16LE(Object.keys(files).length, 8); end.writeUInt16LE(Object.keys(files).length, 10); end.writeUInt32LE(dirBuf.length, 12); end.writeUInt32LE(offset, 16);
  return Buffer.concat([...parts, dirBuf, end]);
}
async function deployVercel(i: DeployInput, access: string): Promise<{ name: string; url: string; buffered: boolean; runtime: 'bun' | 'node-bun-ciphers'; region: string }> {
  const region = /^[a-z]{3}\d$/.test(String(i.region || '')) ? String(i.region) : 'fra1';
  const name = named(i, `polygate-relay-${region}`); const secrets = [i.token, access]; const team = i.teamId ? `&teamId=${encodeURIComponent(i.teamId)}` : '';
  const node = i.runtime === 'node';
  const config = JSON.stringify({ ...(node ? {} : { bunVersion: '1.x' }), regions: [region], rewrites: [{ source: '/(.*)', destination: '/api/relay' }], functions: { 'api/relay.js': { maxDuration: 300 } } });
  // A new relay never goes into a project that already exists (typing the name of one would deploy over it, and a cancel or failure
  // would then delete it). So everything removed below on a cancel is a project this deploy created.
  if (!i.update) { const r = await sendRelayHttp(`https://api.vercel.com/v9/projects/${encodeURIComponent(name)}${i.teamId ? `?teamId=${encodeURIComponent(i.teamId)}` : ''}`, { headers: { authorization: 'Bearer ' + i.token }, signal: cancellable(30000) }, 'platformApi').catch(e => { if (isCancelled()) throw cancelledError(); throw fail(`Vercel could not be reached: ${reason(undefined, String(e?.message || e), secrets)}`); }); await r.body?.cancel().catch(() => {}); if (r.ok) throw fail(`A Vercel project named "${name}" already exists in this account. Choose another name, or leave the name empty for a generated one.`, 409); if (r.status !== 404) throw fail(`Vercel could not confirm that the project name is available (HTTP ${r.status}). Nothing was deployed.`); }
  // Cancelled at any step: the new project is removed again (an update keeps its project).
  const dropProject = () => afterCancel(() => api('Vercel', `https://api.vercel.com/v9/projects/${encodeURIComponent(name)}${i.teamId ? `?teamId=${encodeURIComponent(i.teamId)}` : ''}`, { method: 'DELETE', headers: { authorization: 'Bearer ' + i.token } }, secrets, [404])).catch(() => {});
  let d: any;
  try {
  const created = await api('Vercel', `https://api.vercel.com/v13/deployments?skipAutoDetectionConfirmation=1${team}`, { method: 'POST', headers: json(i.token), body: JSON.stringify({
    name, target: 'production', regions: [region], projectSettings: { framework: null, serverlessFunctionRegion: region }, env: { POLYGATE_RELAY_TOKEN: access },
    files: [{ file: 'api/relay.js', data: sources.vercel, encoding: 'utf-8' }, { file: 'vercel.json', data: config, encoding: 'utf-8' }, { file: 'package.json', data: JSON.stringify({ name, ...(node ? { type: 'module' } : {}), private: true }), encoding: 'utf-8' }] }) }, secrets);
  d = created; const until = Date.now() + 120000;
  while (d.readyState !== 'READY' && Date.now() < until) {
    if (d.readyState === 'ERROR' || d.readyState === 'CANCELED') throw fail(`Vercel could not build the relay (${d.readyState}${d.errorMessage ? ': ' + reason(undefined, d.errorMessage, secrets) : ''}).`);
    await sleep(__timing.poll); stopIfCancelled(); d = await api('Vercel', `https://api.vercel.com/v13/deployments/${created.id}?${team.slice(1)}`, { headers: json(i.token) }, secrets);
  }
  } catch (e) { if (isCancelled() && !i.update && d) await dropProject(); throw e; }
  if (d.readyState !== 'READY') throw fail('Vercel did not finish the deployment within two minutes. Check the project in the Vercel dashboard.');
  const alias: string = (d.alias || []).find((a: string) => a.endsWith('.vercel.app') && !/-[a-z0-9]{9}-/.test(a)) || (d.alias || [])[0] || d.url;
  return { name, url: 'https://' + alias, buffered: false, runtime: node ? 'node-bun-ciphers' : 'bun', region };
}
async function deployNetlify(i: DeployInput, access: string): Promise<{ name: string; url: string; buffered: boolean; runtime: 'node-bun-ciphers'; siteId: string }> {
  const secrets = [i.token, access]; const auth = json(i.token); const base = 'https://api.netlify.com/api/v1';
  let site: any; let name = named(i, 'polygate-relay');
  if (i.update) { site = await api('Netlify', `${base}/sites/${encodeURIComponent(i.update.siteId || name + '.netlify.app')}`, { headers: auth }, secrets); name = String(site?.name || name); }
  else for (let tries = 0; tries < 3 && !site?.id; tries++) {
    const r = await sendRelayHttp(`${base}/sites`, { method: 'POST', headers: auth, body: JSON.stringify({ name }), signal: cancellable(60000) }, 'platformApi');
    const text = await r.text(); let data: any; try { data = JSON.parse(text); } catch { data = {}; }
    if (r.ok) site = data; else if (r.status === 422) name = slug(i.name, 'polygate-relay') + '-' + randomBytes(2).toString('hex'); else throw fail(`Netlify refused the request (HTTP ${r.status}${r.status === 401 ? ', check the token' : ''}): ${reason(data, text, secrets)}`, r.status === 401 ? 400 : 502);
  }
  if (!site?.id) throw fail('Netlify did not accept any site name; try a different one.');
  // A new site starts behind Netlify's team login, which would answer the relay's callers with a login page; the relay has its own access token.
  // If anything after this point fails, the half-made site is removed so a retry does not leave stray sites behind.
  // An update keeps the site, its public setting and its access token as they are, and only publishes the current relay code again.
  try {
    if (!i.update) {
      await api('Netlify', `${base}/sites/${site.id}`, { method: 'PATCH', headers: auth, body: JSON.stringify({ sso_login: false }) }, secrets);
      // The access token must exist before the function is deployed, or the function would start without it.
      await api('Netlify', `${base}/accounts/${site.account_id || site.account_slug}/env?site_id=${site.id}`, { method: 'POST', headers: auth, body: JSON.stringify([{ key: 'POLYGATE_RELAY_TOKEN', values: [{ value: access, context: 'all' }] }]) }, secrets);
    }
    const html = '<!doctype html><title>Polygate relay</title>'; const fn = __zip({ 'relay.js': sources.netlify });
    const deploy = await api('Netlify', `${base}/sites/${site.id}/deploys`, { method: 'POST', headers: auth, body: JSON.stringify({ files: { '/index.html': createHash('sha1').update(html).digest('hex') }, functions: { relay: createHash('sha256').update(fn).digest('hex') } }) }, secrets);
    const octet = { authorization: 'Bearer ' + i.token, 'content-type': 'application/octet-stream' };
    if ((deploy.required || []).length) await api('Netlify', `${base}/deploys/${deploy.id}/files/index.html`, { method: 'PUT', headers: octet, body: html }, secrets);
    await api('Netlify', `${base}/deploys/${deploy.id}/functions/relay?runtime=js`, { method: 'PUT', headers: octet, body: fn }, secrets);
    let d = deploy; const until = Date.now() + 120000;
    while (d.state !== 'ready' && Date.now() < until) {
      if (d.state === 'error') throw fail(`Netlify could not publish the relay: ${reason(undefined, d.error_message || 'deploy error', secrets)}`);
      await sleep(__timing.poll); d = await api('Netlify', `${base}/deploys/${deploy.id}`, { headers: auth }, secrets);
    }
    if (d.state !== 'ready') throw fail('Netlify did not finish the deployment within two minutes. Check the site in the Netlify dashboard.');
  } catch (e) { if (!i.update) await sendRelayHttp(`${base}/sites/${site.id}`, { method: 'DELETE', headers: auth, signal: AbortSignal.timeout(30000) }, 'platformApi').catch(() => {}); throw e; }
  const host = String(site.default_domain || site.ssl_url?.replace(/^https:\/\//, '') || `${name}.netlify.app`);
  return { name, url: `https://${host}/.netlify/functions/relay`, buffered: true, runtime: 'node-bun-ciphers', siteId: String(site.id) };
}
// A Worker needs the account's workers.dev address to be reachable; creating that address would rename the whole account's subdomain, so it is only asked for.
async function deployCloudflare(i: DeployInput, access: string): Promise<{ name: string; url: string; buffered: boolean; runtime: 'cloudflare-worker'; only: 'kilo'; account: string }> {
  const account = String(i.accountId || '').trim().toLowerCase();
  if (!/^[a-f0-9]{32}$/.test(account)) throw new GatewayError('Enter the Cloudflare Account ID: 32 letters and digits, shown in the dashboard under Workers & Pages', 400);
  const secrets = [i.token, access]; const auth = { authorization: 'Bearer ' + i.token }; const base = `https://api.cloudflare.com/client/v4/accounts/${account}`;
  const name = named(i, 'polygate-relay');
  const subdomain = (await api('Cloudflare', `${base}/workers/subdomain`, { headers: auth }, secrets))?.result?.subdomain;
  if (!subdomain) throw fail('This Cloudflare account has no workers.dev address yet. Open Workers & Pages in the Cloudflare dashboard once to create it, then deploy again.', 400);
  // A new relay never replaces a Worker that already exists (the upload would overwrite it, and a failure would then delete it).
  if (!i.update) { const r = await sendRelayHttp(`${base}/workers/scripts/${encodeURIComponent(name)}`, { headers: auth, signal: cancellable(30000) }, 'platformApi').catch(e => { if (isCancelled()) throw cancelledError(); throw fail(`Cloudflare could not be reached: ${reason(undefined, String(e?.message || e), secrets)}`); }); await r.body?.cancel().catch(() => {}); if (r.ok) throw fail(`A Worker named "${name}" already exists in this Cloudflare account. Choose another name, or leave the name empty for a generated one.`, 409); if (r.status !== 404) throw fail(`Cloudflare could not confirm that the Worker name is available (HTTP ${r.status}). Nothing was deployed.`); }
  const multipart: ZaiMailMultipartPart[] = [
    { name: 'metadata', contentType: 'application/json', value: JSON.stringify({ main_module: 'worker.js', compatibility_date: '2025-01-01', bindings: [{ type: 'secret_text', name: 'RELAY_TOKEN', text: access }] }) },
    { name: 'worker.js', filename: 'worker.js', contentType: 'application/javascript+module', value: sources.cloudflare },
  ];
  // A failed upload does not establish ownership: never delete a name after an uncertain write.
  let uploaded = false;
  try { await api('Cloudflare', `${base}/workers/scripts/${encodeURIComponent(name)}`, { method: 'PUT', headers: auth }, secrets, [], multipart);
    uploaded = true;
    await api('Cloudflare', `${base}/workers/scripts/${encodeURIComponent(name)}/subdomain`, { method: 'POST', headers: { ...auth, 'content-type': 'application/json' }, body: JSON.stringify({ enabled: true }) }, secrets); }
  catch (e) { if (!i.update && uploaded) await sendRelayHttp(`${base}/workers/scripts/${encodeURIComponent(name)}`, { method: 'DELETE', headers: auth, signal: AbortSignal.timeout(30000) }, 'platformApi').catch(() => {}); throw e; }
  return { name, url: `https://${name}.${subdomain}.workers.dev`, buffered: false, runtime: 'cloudflare-worker', only: 'kilo', account };
}
const normalizeDenoOrg = (raw: string | undefined) =>
  String(raw || '').trim().toLowerCase().replace(/^https?:\/\//, '').split('/')[0].split('.')[0].trim();
async function deployDeno(i: DeployInput, access: string): Promise<{ name: string; url: string; buffered: boolean; runtime: 'deno-deploy'; only: 'kilo'; siteId: string; account: string }> {
  const org = normalizeDenoOrg(i.accountId);
  if (!/^[a-z0-9][a-z0-9-]{0,62}$/.test(org)) {
    throw new GatewayError('Enter your Deno Deploy organization domain or slug (for example, your-org.deno.net)', 400);
  }
  const secrets = [i.token, access];
  const auth = json(i.token);
  const base = 'https://api.deno.com/v2';
  const name = named(i, 'polygate-relay');
  let appId = i.update?.siteId || '';
  if (!i.update) {
    const exists = await sendRelayHttp(`${base}/apps/${encodeURIComponent(name)}`, { headers: { authorization: 'Bearer ' + i.token }, signal: cancellable(30000) }, 'platformApi')
      .catch(e => { if (isCancelled()) throw cancelledError(); throw fail(`Deno Deploy could not be reached: ${reason(undefined, String(e?.message || e), secrets)}`); });
    await exists.body?.cancel().catch(() => {});
    if (exists.ok) throw fail(`A Deno Deploy app named "${name}" already exists. Choose another name, or leave the name empty for a generated one.`, 409);
    if (exists.status !== 404) throw fail(`Deno Deploy could not confirm that the app name is available (HTTP ${exists.status}). Nothing was deployed.`);
    const created = await api('Deno Deploy', `${base}/apps`, {
      method: 'POST',
      headers: auth,
      body: JSON.stringify({
        slug: name,
        labels: { 'custom.kind': 'polygate-relay' },
        config: { install: 'deno install', runtime: { type: 'dynamic', entrypoint: 'main.ts' } },
      }),
    }, secrets);
    appId = String(created?.id || name);
  } else if (!appId) {
    const info = await api('Deno Deploy', `${base}/apps/${encodeURIComponent(name)}`, { headers: { authorization: 'Bearer ' + i.token } }, secrets);
    appId = String(info?.id || name);
  }
  const baked = sources.deno.replace('"__POLYGATE_RELAY_TOKEN__"', JSON.stringify(access));
  const dropApp = () => afterCancel(() => api('Deno Deploy', `${base}/apps/${encodeURIComponent(appId)}`, { method: 'DELETE', headers: { authorization: 'Bearer ' + i.token } }, secrets, [404])).catch(() => {});
  try {
    const revision = await api('Deno Deploy', `${base}/apps/${encodeURIComponent(appId)}/deploy`, {
      method: 'POST',
      headers: auth,
      body: JSON.stringify({ assets: { 'main.ts': { kind: 'file', content: baked, encoding: 'utf-8' } } }),
    }, secrets);
    const revId = String(revision?.id || '');
    if (!revId) throw fail('Deno Deploy did not return a revision ID.');
    let st = String(revision?.status || 'queued');
    const until = Date.now() + 90000;
    while ((st === 'queued' || st === 'building') && Date.now() < until) {
      await sleep(__timing.poll);
      stopIfCancelled();
      const rev = await api('Deno Deploy', `${base}/revisions/${encodeURIComponent(revId)}`, { headers: { authorization: 'Bearer ' + i.token } }, secrets);
      st = String(rev?.status || '');
    }
    if (st !== 'succeeded') {
      throw fail(st === 'queued' || st === 'building'
        ? 'Deno Deploy did not finish building the revision in time.'
        : `Deno Deploy revision finished with status "${st}".`);
    }
  } catch (e) {
    if (!i.update && appId) await dropApp();
    throw e;
  }
  return { name, url: `https://${name}.${org}.deno.net`, buffered: false, runtime: 'deno-deploy', only: 'kilo', siteId: appId, account: org };
}
// What the Vercel account allows. Limits are the published ones (vercel.com/docs/limits and /docs/functions/configuring-functions/region, read 26 October 2026).
const PLAN_LIMITS: Record<string, { regionsPerProject: number; deploymentsPerDay: number; projects: number | null }> = {
  hobby: { regionsPerProject: 1, deploymentsPerDay: 100, projects: 200 }, pro: { regionsPerProject: 5, deploymentsPerDay: 6000, projects: null }, enterprise: { regionsPerProject: 99, deploymentsPerDay: 24000, projects: null },
};
export type VercelPlan = { plan: string; team: string; teams: number; projects: number; projectsMore: boolean; limits?: (typeof PLAN_LIMITS)[string] };
export async function inspectVercel(rawToken: string, teamId?: string): Promise<VercelPlan> {
  const token = String(rawToken || '').trim(); if (token.length < 8) throw new GatewayError('Enter the platform API token', 400);
  const headers = { authorization: 'Bearer ' + token }; const secrets = [token];
  const teams = (await api('Vercel', 'https://api.vercel.com/v2/teams', { headers }, secrets)).teams || [];
  const team = teamId ? teams.find((t: any) => t.id === teamId || t.slug === teamId) : teams[0];
  const plan = String(team?.billing?.plan || 'unknown').toLowerCase();
  const scope = team?.id ? `&teamId=${encodeURIComponent(team.id)}` : '';
  const list = await api('Vercel', `https://api.vercel.com/v9/projects?limit=100${scope}`, { headers }, secrets);
  return { plan, team: String(team?.slug || ''), teams: teams.length, projects: (list.projects || []).length, projectsMore: !!list.pagination?.next, limits: PLAN_LIMITS[plan] };
}
// Calls the new relay once, with its token, for something that is not limited (the model catalog). Fresh deployments take a few seconds to answer.
// A new Worker is not live on every Cloudflare edge at once (early requests get Cloudflare's own "not found" page), so it must answer its ping several times in a row.
async function verifyWorker(url: string, token: string): Promise<{ reachable: boolean; status: number }> {
  let status = 0, streak = 0;
  for (let i = 0; i < 60 && streak < 4; i++) {
    stopIfCancelled();
    try { const r = await sendRelayHttp(url, { headers: { 'x-relay-key': token, 'x-relay-control': 'ping' }, signal: cancellable(15000) }, 'relayVerify'); status = r.status; const json = (r.headers.get('content-type') || '').includes('json'); await r.body?.cancel(); streak = r.ok && json ? streak + 1 : 0; } catch { stopIfCancelled(); streak = 0; }
    if (streak < 4 && i < 59) await sleep(__timing.verify);
  }
  return { reachable: streak >= 4, status };
}
export async function verifyRelay(url: string, token: string): Promise<{ reachable: boolean; status: number }> {
  let status = 0;
  for (let i = 0; i < 8; i++) {
    stopIfCancelled();
    try { const r = await sendRelayHttp(url, { headers: { 'x-relay-key': token, 'x-relay-target': 'https://opencode.ai', 'x-relay-path': '/inference/v1/models' }, signal: cancellable(15000) }, 'relayVerify'); status = r.status; await r.body?.cancel(); if (r.ok) return { reachable: true, status }; } catch { stopIfCancelled(); status = 0; }
    if (i < 7) await sleep(__timing.verify);
  }
  return { reachable: false, status };
}
export async function deployRelay(input: DeployInput): Promise<DeployResult> {
  if (!PLATFORMS.includes(input.platform)) throw new GatewayError('Choose Vercel, Netlify, Cloudflare or Deno Deploy', 400);
  const token = String(input.token || '').trim(); if (token.length < 8) throw new GatewayError('Enter the platform API token', 400);
  const i = { ...input, token }; const access = input.update?.access || accessToken();
  const made = i.platform === 'netlify' ? await deployNetlify(i, access) : i.platform === 'cloudflare' ? await deployCloudflare(i, access) : i.platform === 'deno' ? await deployDeno(i, access) : await deployVercel(i, access);
  // Cancelled after the relay went up but before Polygate saved it: it is removed from the platform, so nothing is left running unseen.
  let check: Awaited<ReturnType<typeof verifyRelay>>;
  try { stopIfCancelled(); check = (i.platform === 'cloudflare' || i.platform === 'deno') ? await verifyWorker(made.url, access) : await verifyRelay(made.url, access); stopIfCancelled(); }
  catch (e) { if (isCancelled() && !i.update) await afterCancel(() => removeFromPlatform({ platform: i.platform, token, name: made.name, teamId: i.teamId, accountId: (i as any).accountId, siteId: (made as any).siteId })).catch(() => {}); throw e; }
  const workerDetail = i.platform === 'deno'
    ? 'The Deno Deploy relay answered its status check through its access token. It forwards to Z.ai, Kilo, and custom providers.'
    : 'The Worker answered its status check several times in a row through its access token. It forwards to any public HTTPS host except OpenCode traffic, which Polygate does not send it.';
  return { platform: i.platform, ...made, accessToken: access, ...check, detail: check.reachable ? ((i.platform === 'cloudflare' || i.platform === 'deno') ? workerDetail : 'The relay answered a catalog request through its access token.') : `The relay was deployed but did not answer yet (HTTP ${check.status || 'no answer'}). Give it a minute and use Test.` };
}
// Removes what deployRelay made on the platform, so deleting a relay in Polygate does not leave a project, site or Worker running (and counting toward a plan's limits).
// A project that is already gone counts as removed.
export async function removeFromPlatform(input: { platform: Platform; token: string; name: string; siteId?: string; accountId?: string; teamId?: string }): Promise<void> {
  if (!PLATFORMS.includes(input.platform)) throw new GatewayError('Choose Vercel, Netlify, Cloudflare or Deno Deploy', 400);
  const token = String(input.token || '').trim(); if (token.length < 8) throw new GatewayError('Enter the platform API token', 400);
  const name = String(input.name || ''); if (!/^[a-z0-9][a-z0-9-]{0,62}$/.test(name)) throw new GatewayError('This relay has no usable platform name to remove', 400);
  const secrets = [token]; const gone = [404];
  if (input.platform === 'vercel') { await api('Vercel', `https://api.vercel.com/v9/projects/${encodeURIComponent(name)}${input.teamId ? `?teamId=${encodeURIComponent(input.teamId)}` : ''}`, { method: 'DELETE', headers: { authorization: 'Bearer ' + token } }, secrets, gone); return; }
  if (input.platform === 'netlify') { await api('Netlify', `https://api.netlify.com/api/v1/sites/${encodeURIComponent(input.siteId || name + '.netlify.app')}`, { method: 'DELETE', headers: { authorization: 'Bearer ' + token } }, secrets, gone); return; }
  if (input.platform === 'deno') { await api('Deno Deploy', `https://api.deno.com/v2/apps/${encodeURIComponent(input.siteId || name)}`, { method: 'DELETE', headers: { authorization: 'Bearer ' + token } }, secrets, gone); return; }
  const account = String(input.accountId || '').trim().toLowerCase();
  if (!/^[a-f0-9]{32}$/.test(account)) throw new GatewayError('Enter the Cloudflare Account ID: 32 letters and digits, shown in the dashboard under Workers & Pages', 400);
  await api('Cloudflare', `https://api.cloudflare.com/client/v4/accounts/${account}/workers/scripts/${encodeURIComponent(name)}`, { method: 'DELETE', headers: { authorization: 'Bearer ' + token } }, secrets, gone);
}
