import { createHash, randomBytes } from 'node:crypto';
import { readFileSync, unlinkSync } from 'node:fs';
import { join } from 'node:path';
import mailWorkerModule from '../resources/mail-worker/src/index.js' with { type: 'text' };
import { logEvent } from './logbook';
import { GatewayError } from './queue';
import { persist, redactError, settings, stateDir } from './state';
import type { ZaiMailDomain, ZaiMailSettings } from './types';
import { zaiState } from './zai-pool';

const CF_API = 'https://api.cloudflare.com/client/v4';
const CF_PERM_HINT =
  'Token needs Account -> Workers Scripts: Edit, Workers KV Storage: Edit, Zone -> Zone: Read, Zone -> DNS: Edit, Zone -> Email Routing Rules: Edit, and Zone -> Zone Settings: Edit.';
const DOMAIN_RE = /^(?=.{4,253}$)(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)+(?:[a-z]{2,63}|xn--[a-z0-9-]{1,59})$/;
const MASK = '••••••••';

const mailWorkerSource = mailWorkerModule as unknown as string;

export const __mailTiming = { verifyDelayMs: 2500 };

export function mailState(): ZaiMailSettings {
  const z = zaiState();
  if (!z.mail) {
    z.mail = {
      cfAuthMode: 'token',
      workerName: 'zai-mail',
      domains: [],
      rotateDomains: true,
      blockedDomains: [],
    };
  }
  z.mail.domains ??= [];
  z.mail.blockedDomains ??= [];
  if (!z.mail.workerName) z.mail.workerName = 'zai-mail';
  return z.mail;
}

export function normalizeDomain(raw: unknown): string {
  return String(raw || '').trim().toLowerCase().replace(/^@+/, '');
}

export function validDomain(domain: string): boolean {
  return DOMAIN_RE.test(domain);
}

export function domainsInUse(mail = mailState()): string[] {
  const doms = (mail.domains || []).filter(d => d.enabled !== false).map(d => normalizeDomain(d.domain)).filter(Boolean);
  const routed = (mail.domains || [])
    .filter(d => d.enabled !== false && (d.routingStatus === 'routed' || d.routingStatus === 'active' || d.routingStatus === 'ready'))
    .map(d => normalizeDomain(d.domain));
  const active = normalizeDomain(mail.activeDomain);
  if (mail.rotateDomains !== false) {
    return [...routed].sort((a, b) => (a === active ? -1 : b === active ? 1 : 0));
  }
  return active && doms.includes(active) ? [active] : [];
}

export function usableMailDomains(mail = mailState()): string[] {
  const blocked = new Set((mail.blockedDomains || []).map(d => normalizeDomain(d)));
  try {
    for (const line of readFileSync(join(stateDir, 'zai-generator', 'blocked_domains.txt'), 'utf8').split(/\r?\n/)) {
      if (line.trim()) blocked.add(normalizeDomain(line.split('\t')[0]));
    }
  } catch { /* no worker block ledger yet */ }
  return domainsInUse(mail).filter(d => !blocked.has(d));
}

export function isMailReady(mail = mailState()): boolean {
  const inUse = domainsInUse(mail);
  const doneSet = new Set(
    (mail.domains || [])
      .filter(d => d.routingStatus === 'routed' || d.routingStatus === 'active' || d.routingStatus === 'ready')
      .map(d => normalizeDomain(d.domain))
  );
  return Boolean(
    inUse.length > 0 &&
      mail.inboxUrl &&
      mail.inboxSecret &&
      mail.inboxOk &&
      inUse.every(d => doneSet.has(d))
  );
}

export function publicMailSettings(mail = mailState()) {
  return {
    cfAuthMode: mail.cfAuthMode || 'token',
    cfApiToken: mail.cfApiToken ? MASK : '',
    cfApiTokenSet: Boolean(mail.cfApiToken),
    cfEmail: mail.cfEmail || '',
    cfGlobalKey: mail.cfGlobalKey ? MASK : '',
    cfGlobalKeySet: Boolean(mail.cfGlobalKey),
    cfAccountId: mail.cfAccountId || '',
    workerName: mail.workerName || 'zai-mail',
    workerUrl: mail.workerUrl || '',
    inboxUrl: mail.inboxUrl || '',
    inboxSecret: mail.inboxSecret ? MASK : '',
    inboxSecretSet: Boolean(mail.inboxSecret),
    inboxOk: !!mail.inboxOk,
    domains: (mail.domains || []).map(d => ({ ...d })),
    rotateDomains: mail.rotateDomains !== false,
    activeDomain: mail.activeDomain || '',
    blockedDomains: (mail.blockedDomains || []).slice(),
    usableDomains: usableMailDomains(mail),
    ready: isMailReady(mail),
  };
}

/**
 * The Mail Worker refused the inbox secret or is gone (deleted from
 * Cloudflare, secret rotated, URL changed). Polling longer never fixes that
 * (main.py:1636-1638), so readiness is withdrawn until the inbox is re-tested.
 */
export function invalidateInbox(reason: string): void {
  const mail = mailState();
  if (!mail.inboxOk) return;
  mail.inboxOk = false;
  persist();
  logEvent('warn', 'zai-mail', `Inbox marked unverified: ${redactError(reason, 200)}`);
}

export function markDomainBlocked(rawDomain: string): string[] {
  const domain = normalizeDomain(rawDomain);
  if (!domain) return mailState().blockedDomains || [];
  const mail = mailState();
  mail.blockedDomains ??= [];
  if (!mail.blockedDomains.includes(domain)) {
    mail.blockedDomains.push(domain);
    persist();
    logEvent('warn', 'zai-mail', `Marked email domain "${domain}" blocked after EMAIL_DOMAIN_BLOCKED`);
  }
  return mail.blockedDomains.slice();
}

export function clearBlockedDomains(): string[] {
  const mail = mailState();
  mail.blockedDomains = [];
  try { unlinkSync(join(stateDir, 'zai-generator', 'blocked_domains.txt')); } catch { /* no ledger yet */ }
  persist();
  return [];
}

export function updateMailSettings(patch: Record<string, any>) {
  const mail = mailState();
  if (patch.cfAuthMode === 'token' || patch.cfAuthMode === 'global') mail.cfAuthMode = patch.cfAuthMode;
  if (typeof patch.cfApiToken === 'string' && patch.cfApiToken !== MASK) {
    mail.cfApiToken = patch.cfApiToken.trim();
  }
  if (typeof patch.cfEmail === 'string') mail.cfEmail = patch.cfEmail.trim();
  if (typeof patch.cfGlobalKey === 'string' && patch.cfGlobalKey !== MASK) {
    mail.cfGlobalKey = patch.cfGlobalKey.trim();
  }
  if (typeof patch.cfAccountId === 'string') {
    const clean = patch.cfAccountId.trim().toLowerCase();
    if (clean && !/^[a-f0-9]{32}$/.test(clean)) {
      throw new GatewayError('Cloudflare Account ID must be 32 hexadecimal characters', 400);
    }
    mail.cfAccountId = clean;
  }
  if (typeof patch.workerName === 'string') {
    const clean = patch.workerName.trim().toLowerCase().replace(/[^a-z0-9-]+/g, '-').replace(/^-+|-+$/g, '').slice(0, 50);
    if (clean) mail.workerName = clean;
  }
  if (typeof patch.inboxUrl === 'string') {
    const u = patch.inboxUrl.trim().replace(/\/+$/, '');
    if (u !== mail.inboxUrl) mail.inboxOk = false;
    if (u) {
      let parsed: URL;
      try {
        parsed = new URL(u);
      } catch {
        throw new GatewayError('Invalid Worker inbox URL', 400);
      }
      if (!/^https?:$/.test(parsed.protocol) || parsed.pathname !== '/inbox' || parsed.search || parsed.hash) {
        throw new GatewayError('Use the exact production /inbox URL without query parameters', 400);
      }
      mail.inboxUrl = u;
      mail.workerUrl = parsed.origin;
    } else {
      mail.inboxUrl = '';
      mail.workerUrl = '';
    }
  }
  if (typeof patch.inboxSecret === 'string' && patch.inboxSecret !== MASK) {
    if (patch.inboxSecret.trim() !== mail.inboxSecret) mail.inboxOk = false;
    mail.inboxSecret = patch.inboxSecret.trim();
  }
  if (typeof patch.rotateDomains === 'boolean') mail.rotateDomains = patch.rotateDomains;
  if (typeof patch.activeDomain === 'string') mail.activeDomain = normalizeDomain(patch.activeDomain);

  if (Array.isArray(patch.domains)) {
    const existingByName = new Map((mail.domains || []).map(d => [normalizeDomain(d.domain), d]));
    const next: ZaiMailDomain[] = [];
    const seen = new Set<string>();
    for (const item of patch.domains) {
      const dom = normalizeDomain(typeof item === 'string' ? item : item?.domain);
      if (!dom || seen.has(dom)) continue;
      if (!validDomain(dom)) throw new GatewayError(`Invalid email domain "${dom}"`, 400);
      seen.add(dom);
      const prev = existingByName.get(dom);
      next.push({
        domain: dom,
        enabled: typeof item === 'object' ? item.enabled !== false : true,
        routingStatus: (typeof item === 'object' ? item.routingStatus : undefined) ?? prev?.routingStatus,
        zoneId: (typeof item === 'object' ? item.zoneId : undefined) ?? prev?.zoneId,
        catchAllTag: (typeof item === 'object' ? item.catchAllTag : undefined) ?? prev?.catchAllTag,
        lastCheckedAt: (typeof item === 'object' ? item.lastCheckedAt : undefined) ?? prev?.lastCheckedAt,
      });
    }
    mail.domains = next;
    if (mail.activeDomain && !seen.has(mail.activeDomain)) {
      mail.activeDomain = next[0]?.domain || '';
    } else if (!mail.activeDomain && next.length) {
      mail.activeDomain = next[0].domain;
    }
  }
  persist();
  return publicMailSettings(mail);
}

type CfAuthOverride = {
  cfAuthMode?: 'token' | 'global';
  cfApiToken?: string;
  cfEmail?: string;
  cfGlobalKey?: string;
  cfAccountId?: string;
};

function cfHeaders(override?: CfAuthOverride): { headers: Record<string, string>; secrets: string[] } {
  const mail = mailState();
  const mode = override?.cfAuthMode || mail.cfAuthMode || 'token';
  if (mode === 'global') {
    const email = (override?.cfEmail ?? mail.cfEmail ?? '').trim();
    const key = (override?.cfGlobalKey && override.cfGlobalKey !== MASK ? override.cfGlobalKey : mail.cfGlobalKey ?? '').trim();
    if (!email || !key) throw new GatewayError('Enter Cloudflare account email and Global API Key', 400);
    return { headers: { 'x-auth-email': email, 'x-auth-key': key }, secrets: [key] };
  }
  const token = (override?.cfApiToken && override.cfApiToken !== MASK ? override.cfApiToken : mail.cfApiToken ?? '').trim();
  if (!token) throw new GatewayError('Enter or save a Cloudflare API token first', 400);
  return { headers: { authorization: `Bearer ${token}` }, secrets: [token] };
}

function scrub(msg: string, extraSecrets: string[]): string {
  let out = redactError(msg, 500);
  for (const s of extraSecrets) {
    if (s && s.length > 4) out = out.split(s).join('[redacted]');
  }
  return out;
}

async function cfCall<T = any>(
  method: string,
  path: string,
  opts: { body?: any; override?: CfAuthOverride; rawBody?: BodyInit } = {}
): Promise<T> {
  const { headers, secrets } = cfHeaders(opts.override);
  const reqHeaders: Record<string, string> = { ...headers };
  let body: BodyInit | undefined = opts.rawBody;
  if (body === undefined && opts.body !== undefined) {
    reqHeaders['content-type'] = 'application/json';
    body = JSON.stringify(opts.body);
  }
  let r: Response;
  try {
    r = await fetch(`${CF_API}${path}`, {
      method,
      headers: reqHeaders,
      body,
      signal: AbortSignal.timeout(30_000),
    });
  } catch (e: any) {
    throw new GatewayError(`Cloudflare API unreachable: ${scrub(String(e?.message || e), secrets)}`, 502);
  }
  const text = await r.text();
  let json: any;
  try {
    json = JSON.parse(text);
  } catch {
    json = {};
  }
  if (!r.ok || json?.success === false) {
    const msgs = Array.isArray(json?.errors) && json.errors.length
      ? json.errors.map((e: any) => e?.message || String(e)).join('; ')
      : `HTTP ${r.status}`;
    const hint = r.status === 401 || r.status === 403 ? ` — ${CF_PERM_HINT}` : '';
    throw new GatewayError(scrub(msgs + hint, secrets), r.status === 401 || r.status === 403 ? 400 : 502);
  }
  return json as T;
}

/** GET every page of a paginated Cloudflare list endpoint. */
async function cfList<T = any>(path: string, override?: CfAuthOverride, perPage = 50): Promise<T[]> {
  const out: T[] = [];
  const sep = path.includes('?') ? '&' : '?';
  for (let page = 1; page <= 50; page++) {
    const res = await cfCall<any>('GET', `${path}${sep}per_page=${perPage}&page=${page}`, { override });
    const batch = Array.isArray(res?.result) ? res.result : [];
    out.push(...batch);
    const info = res?.result_info;
    const totalPages = Number(info?.total_pages) || 0;
    if (totalPages ? page >= totalPages : batch.length < perPage) break;
  }
  return out;
}

async function findZoneForDomain(domain: string, override?: CfAuthOverride): Promise<{ id: string; name: string; status: string; accountId?: string }> {
  const labels = domain.split('.');
  for (let i = 0; i < labels.length - 1; i++) {
    const cand = labels.slice(i).join('.');
    const res = await cfCall<any>('GET', `/zones?name=${encodeURIComponent(cand)}`, { override });
    const first = Array.isArray(res?.result) ? res.result[0] : undefined;
    if (first?.id) {
      return {
        id: String(first.id),
        name: String(first.name || cand).toLowerCase().replace(/\.$/, ''),
        status: String(first.status || ''),
        accountId: first.account?.id ? String(first.account.id).toLowerCase() : undefined,
      };
    }
  }
  throw new GatewayError(
    `${domain} is not in this Cloudflare account — add the domain to Cloudflare and point its nameservers first.`,
    404
  );
}

async function resolveCfAccountId(override?: CfAuthOverride): Promise<string> {
  const mail = mailState();
  const explicit = (override?.cfAccountId ?? mail.cfAccountId ?? '').trim().toLowerCase();
  if (explicit) {
    if (!/^[a-f0-9]{32}$/.test(explicit)) throw new GatewayError('Cloudflare Account ID must be 32 hexadecimal characters', 400);
    return explicit;
  }
  const accts: any[] = (await cfList<any>('/accounts', override, 50)).filter((a: any) => a?.id);
  if (accts.length === 1) return String(accts[0].id).toLowerCase();
  if (!accts.length) throw new GatewayError('No Cloudflare accounts visible with this credential; enter your Account ID.', 400);

  const ids = new Set(accts.map(a => String(a.id).toLowerCase()));
  for (const dom of mail.domains || []) {
    try {
      const z = await findZoneForDomain(dom.domain, override);
      if (z.accountId && ids.has(z.accountId)) return z.accountId;
    } catch {
      // Try next configured domain.
    }
  }
  const listing = accts.map(a => `${a.name || 'account'}: ${a.id}`).join('; ');
  throw new GatewayError(`Multiple Cloudflare accounts visible (${listing}). Paste the Account ID that owns your domain.`, 400);
}

async function ensureMailKvNamespace(accountId: string, title = 'MAIL', override?: CfAuthOverride): Promise<string> {
  const namespaces = await cfList<any>(`/accounts/${accountId}/storage/kv/namespaces`, override, 100);
  const existing = namespaces.find((ns: any) => String(ns?.title || '').toUpperCase() === title.toUpperCase());
  if (existing?.id) return String(existing.id);

  const created = await cfCall<any>('POST', `/accounts/${accountId}/storage/kv/namespaces`, {
    body: { title },
    override,
  });
  const id = created?.result?.id;
  if (!id) throw new GatewayError('Cloudflare created KV namespace without returning an ID', 502);
  return String(id);
}

export async function testWorkerInbox(rawUrl?: string, rawSecret?: string): Promise<{ ok: boolean; status?: number; count?: number; error?: string }> {
  const mail = mailState();
  const inboxUrl = (rawUrl || mail.inboxUrl || '').trim();
  const secret = (rawSecret && rawSecret !== MASK ? rawSecret : mail.inboxSecret || '').trim();
  const result = (value: { ok: boolean; status?: number; count?: number; error?: string }) => {
    if (inboxUrl === mail.inboxUrl && secret === mail.inboxSecret) { mail.inboxOk = value.ok; persist(); }
    return value;
  };
  if (!inboxUrl) return result({ ok: false, error: 'Worker inbox URL is not configured' });
  let parsed: URL;
  try {
    parsed = new URL(inboxUrl);
    if (!/^https?:$/.test(parsed.protocol) || parsed.pathname !== '/inbox' || parsed.search || parsed.hash) {
      return result({ ok: false, error: 'Use the production /inbox URL without query parameters' });
    }
  } catch {
    return result({ ok: false, error: 'Worker inbox URL is invalid' });
  }
  if (!secret) return result({ ok: false, error: 'INBOX_SECRET is not configured - deploy the worker first' });

  let lastStatus = 0;
  let lastError = 'Inbox check failed';
  for (let attempt = 0; attempt < 4; attempt++) {
    try {
      const r = await fetch(`${inboxUrl}?k=${encodeURIComponent(secret)}`, {
        signal: AbortSignal.timeout(8_000),
        redirect: 'manual',
      });
      lastStatus = r.status;
      if (r.status === 200) {
        const body: any = await r.json().catch(() => null);
        if (Array.isArray(body)) {
          return result({ ok: true, status: 200, count: body.length });
        }
        return result({ ok: false, status: 200, error: 'HTTP 200 did not return an inbox message array' });
      }
      await r.body?.cancel().catch(() => {});
      if (r.status === 404) return result({ ok: false, status: 404, error: 'HTTP 404: wrong worker endpoint (/inbox missing)' });
      if (r.status === 401) lastError = 'HTTP 401: INBOX_SECRET mismatch — redeploy worker';
      else if (r.status === 503) lastError = 'HTTP 503: worker unavailable or INBOX_SECRET unset';
      else lastError = `HTTP ${r.status}: inbox verification failed`;
    } catch (e: any) {
      lastError = `Inbox request failed: ${redactError(String(e?.message || e))}`;
    }
    if (attempt < 3 && __mailTiming.verifyDelayMs > 0) {
      await new Promise(resolve => setTimeout(resolve, __mailTiming.verifyDelayMs));
    }
  }
  return result({ ok: false, status: lastStatus || undefined, error: lastError });
}

export async function deployMailWorker(opts: CfAuthOverride & { workerName?: string; inboxSecret?: string } = {}) {
  const mail = mailState();
  const workerName = (opts.workerName || mail.workerName || 'zai-mail')
    .trim()
    .toLowerCase()
    .replace(/[^a-z0-9-]+/g, '-')
    .replace(/^-+|-+$/g, '') || 'zai-mail';

  const accountId = await resolveCfAccountId(opts);
  const subdomainRes = await cfCall<any>('GET', `/accounts/${accountId}/workers/subdomain`, { override: opts });
  const subdomain = String(subdomainRes?.result?.subdomain || '').trim();
  if (!subdomain) {
    throw new GatewayError(
      'This Cloudflare account does not have a workers.dev subdomain yet. Open Workers & Pages once in Cloudflare dashboard to activate it.',
      400
    );
  }

  const kvId = await ensureMailKvNamespace(accountId, 'MAIL', opts);
  const secret =
    (opts.inboxSecret && opts.inboxSecret !== MASK ? opts.inboxSecret.trim() : '') ||
    mail.inboxSecret ||
    randomBytes(24).toString('base64url');

  const form = new FormData();
  form.append(
    'metadata',
    new Blob(
      [
        JSON.stringify({
          main_module: 'index.js',
          compatibility_date: '2025-01-01',
          bindings: [
            { type: 'kv_namespace', name: 'MAIL', namespace_id: kvId },
            { type: 'secret_text', name: 'INBOX_SECRET', text: secret },
          ],
        }),
      ],
      { type: 'application/json' }
    )
  );
  form.append('index.js', new Blob([mailWorkerSource], { type: 'application/javascript+module' }), 'index.js');

  await cfCall('PUT', `/accounts/${accountId}/workers/scripts/${encodeURIComponent(workerName)}`, {
    rawBody: form,
    override: opts,
  });

  await cfCall('POST', `/accounts/${accountId}/workers/scripts/${encodeURIComponent(workerName)}/subdomain`, {
    body: { enabled: true },
    override: opts,
  });

  const workerUrl = `https://${workerName}.${subdomain}.workers.dev`;
  const inboxUrl = `${workerUrl}/inbox`;

  mail.cfAccountId = accountId;
  mail.workerName = workerName;
  mail.workerUrl = workerUrl;
  mail.inboxUrl = inboxUrl;
  mail.inboxSecret = secret;
  if (opts.cfAuthMode) mail.cfAuthMode = opts.cfAuthMode;
  if (opts.cfApiToken && opts.cfApiToken !== MASK) mail.cfApiToken = opts.cfApiToken.trim();
  if (opts.cfEmail) mail.cfEmail = opts.cfEmail.trim();
  if (opts.cfGlobalKey && opts.cfGlobalKey !== MASK) mail.cfGlobalKey = opts.cfGlobalKey.trim();
  persist();

  const probe = await testWorkerInbox(inboxUrl, secret);
  logEvent('info', 'zai-mail', `Deployed Cloudflare email worker ${workerName} (${workerUrl})`);
  return {
    ok: probe.ok,
    workerName,
    workerUrl,
    inboxUrl,
    kvId,
    accountId,
    probe,
    mail: publicMailSettings(mail),
    ...(probe.ok ? {} : { error: probe.error || 'Worker deployed, waiting for edge propagation' }),
  };
}

function ruleSemantics(rule: any) {
  return {
    enabled: Boolean(rule?.enabled),
    actions: Array.isArray(rule?.actions)
      ? rule.actions.map((a: any) => ({ type: String(a?.type || ''), value: Array.isArray(a?.value) ? a.value : [] }))
      : [],
    matchers: Array.isArray(rule?.matchers)
      ? rule.matchers.map((m: any) => ({ type: String(m?.type || ''), field: String(m?.field || ''), value: String(m?.value || '') }))
      : [],
  };
}

function ruleFingerprint(zoneId: string, domain: string, worker: string, rule: any): string {
  const payload = JSON.stringify([zoneId, domain, worker, rule || {}]);
  return createHash('sha256').update(payload).digest('hex');
}

function isDisposableRule(rule: any, expected: ReturnType<typeof ruleSemantics>): boolean {
  if (!rule || Object.keys(rule).length === 0) return true;
  const sem = ruleSemantics(rule);
  if (JSON.stringify(sem) === JSON.stringify(expected)) return true;
  return (
    sem.enabled === false &&
    sem.actions.length === 1 &&
    sem.actions[0].type === 'drop' &&
    sem.actions[0].value.length === 0
  );
}

export async function configureEmailRouting(
  rawDomain: string,
  opts: CfAuthOverride & { replaceExisting?: boolean; confirmationFingerprint?: string } = {}
) {
  const mail = mailState();
  const domain = normalizeDomain(rawDomain);
  if (!validDomain(domain)) throw new GatewayError('Enter a valid domain name (for example, example.com)', 400);

  const zone = await findZoneForDomain(domain, opts);
  if (domain !== zone.name) {
    throw new GatewayError(`Automatic subdomain routing is unsupported (zone apex is ${zone.name}). Route subdomains manually in Cloudflare.`, 400);
  }
  if (zone.status && zone.status !== 'active') {
    throw new GatewayError(`Cloudflare zone for ${zone.name} is "${zone.status}". Complete nameserver delegation at your registrar first.`, 400);
  }

  const worker = mail.workerName || 'zai-mail';
  const catchAllPath = `/zones/${zone.id}/email/routing/rules/catch_all`;
  const existing = (await cfCall<any>('GET', catchAllPath, { override: opts }))?.result || {};
  const desiredRule = {
    enabled: true,
    matchers: [{ type: 'all' }],
    actions: [{ type: 'worker', value: [worker] }],
  };
  const expected = ruleSemantics(desiredRule);

  if (!isDisposableRule(existing, expected)) {
    const fp = ruleFingerprint(zone.id, domain, worker, existing);
    if (opts.replaceExisting !== true || !opts.confirmationFingerprint || opts.confirmationFingerprint !== fp) {
      return {
        ok: false,
        domain,
        zone: zone.name,
        worker,
        needsConfirmation: true,
        confirmationFingerprint: fp,
        existingRule: ruleSemantics(existing),
        expectedRule: expected,
        error: opts.confirmationFingerprint
          ? 'Existing catch-all rule changed on Cloudflare; review it again before replacing.'
          : 'An existing catch-all rule is active on this domain; confirm replacement to point it at the Z.ai mail worker.',
      };
    }
  }

  let routingEnabled = false;
  let enableError = '';
  try {
    const status = await cfCall<any>('GET', `/zones/${zone.id}/email/routing`, { override: opts });
    routingEnabled = Boolean(status?.result?.enabled);
  } catch {
    routingEnabled = false;
  }
  if (!routingEnabled) {
    try {
      await cfCall('POST', `/zones/${zone.id}/email/routing/dns`, { body: { name: zone.name }, override: opts });
    } catch (firstErr: any) {
      try {
        await cfCall('POST', `/zones/${zone.id}/email/routing/enable`, { body: {}, override: opts });
      } catch {
        enableError = String(firstErr?.message || firstErr);
      }
    }
  }

  const current = (await cfCall<any>('GET', catchAllPath, { override: opts }))?.result || {};
  if (JSON.stringify(ruleSemantics(current)) !== JSON.stringify(expected)) {
    if (JSON.stringify(ruleSemantics(current)) !== JSON.stringify(ruleSemantics(existing))) {
      return {
        ok: false,
        domain,
        zone: zone.name,
        worker,
        needsConfirmation: true,
        confirmationFingerprint: ruleFingerprint(zone.id, domain, worker, current),
        existingRule: ruleSemantics(current),
        expectedRule: expected,
        error: 'Catch-all rule changed concurrently while enabling Email Routing.',
      };
    }
    await cfCall('PUT', catchAllPath, {
      body: { name: `${worker} catch-all`, ...desiredRule },
      override: opts,
    });
  }

  const readBack = (await cfCall<any>('GET', catchAllPath, { override: opts }))?.result || {};
  if (JSON.stringify(ruleSemantics(readBack)) !== JSON.stringify(expected)) {
    throw new GatewayError('Cloudflare catch-all rule did not read back pointing at the worker', 502);
  }

  mail.domains ??= [];
  let entry = mail.domains.find(d => normalizeDomain(d.domain) === domain);
  if (!entry) {
    entry = { domain, enabled: true };
    mail.domains.push(entry);
  }
  entry.routingStatus = enableError ? 'partial' : 'routed';
  entry.zoneId = zone.id;
  entry.catchAllTag = String(readBack?.tag || readBack?.id || '');
  entry.lastCheckedAt = Date.now();
  if (!mail.activeDomain) mail.activeDomain = domain;
  persist();

  if (enableError) {
    return {
      ok: false,
      domain,
      zone: zone.name,
      worker,
      error: `Catch-all rule points at ${worker}, but Email Routing could not be enabled automatically (${enableError}). Enable Email Routing once in Cloudflare dashboard.`,
      mail: publicMailSettings(mail),
    };
  }
  logEvent('info', 'zai-mail', `Configured Email Routing catch-all for ${domain} -> ${worker}`);
  return {
    ok: true,
    domain,
    zone: zone.name,
    worker,
    routingStatus: 'routed',
    mail: publicMailSettings(mail),
  };
}

export type InboxMessage = {
  to: string;
  from: string;
  subject: string;
  link: string | null;
  ts: number;
};

export async function fetchInboxMessages(toAddress?: string): Promise<InboxMessage[]> {
  const mail = mailState();
  if (!mail.inboxUrl || !mail.inboxSecret) {
    throw new GatewayError('Worker inbox URL or secret is not configured', 400);
  }
  const u = new URL(mail.inboxUrl);
  u.searchParams.set('k', mail.inboxSecret);
  if (toAddress) u.searchParams.set('to', toAddress);
  const r = await fetch(u.toString(), { signal: AbortSignal.timeout(10_000), redirect: 'manual' });
  if (!r.ok) {
    await r.body?.cancel().catch(() => {});
    throw new GatewayError(`Worker inbox answered HTTP ${r.status}`, r.status === 401 ? 401 : 502);
  }
  const body = await r.json().catch(() => null);
  return Array.isArray(body) ? (body as InboxMessage[]) : [];
}

export async function pollVerificationLink(
  email: string,
  opts: { timeoutMs?: number; intervalMs?: number; sinceMs?: number } = {}
): Promise<InboxMessage | null> {
  const target = email.trim().toLowerCase();
  const timeoutMs = opts.timeoutMs ?? 90_000;
  const intervalMs = opts.intervalMs ?? 2_500;
  const since = opts.sinceMs ?? 0;
  const deadline = Date.now() + timeoutMs;

  while (Date.now() < deadline) {
    try {
      const messages = await fetchInboxMessages(target);
      const match = messages.find(
        m => m && m.to?.toLowerCase() === target && (!since || m.ts >= since - 5_000) && typeof m.link === 'string' && m.link.length > 0
      );
      if (match) return match;
    } catch {
      // Transient inbox read failure: retry until deadline.
    }
    const remaining = deadline - Date.now();
    if (remaining <= 0) break;
    await new Promise(resolve => setTimeout(resolve, Math.min(intervalMs, remaining)));
  }
  return null;
}

export function clearUnusedMailNotice(): void {
  void settings;
}
