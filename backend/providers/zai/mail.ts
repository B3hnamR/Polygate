import { AsyncLocalStorage } from 'node:async_hooks';
import { createHash, randomBytes } from 'node:crypto';
import { readFileSync, unlinkSync } from 'node:fs';
import { join } from 'node:path';
import mailWorkerModule from '../../../resources/mail-worker/src/index.js' with { type: 'text' };
import { logEvent } from '../../logbook';
import { GatewayError } from '../../queue';
import { persist, redactError, settings, providerData, zaiMailPolicy } from '../../state';
import {
  isCustomInboxUrlPolicy,
  isDisposableRulePolicy,
  normalizeDomainPolicy,
  normalizeInboxUrlPolicy,
  ruleFingerprintPolicy,
  ruleSemanticsPolicy,
  validDomainPolicy,
} from './mail-policy';
import type { ZaiMailDomain, ZaiMailSettings } from '../../types';
import { selectedFetch } from '../../routing/selected-fetch';
import { zaiMailSender, type ZaiMailMultipartPart } from '../native-transport';
import { zaiState } from './pool';

const CF_API = 'https://api.cloudflare.com/client/v4';
const CF_PERM_HINT =
  'Token needs Account -> Workers Scripts: Edit, Workers KV Storage: Edit, Account Settings: Read, Zone -> Zone: Read, Zone -> DNS: Edit, Zone -> Email Routing Rules: Edit, and Zone -> Zone Settings: Edit.';
const DOMAIN_RE = /^(?=.{4,253}$)(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)+(?:[a-z]{2,63}|xn--[a-z0-9-]{1,59})$/;
const MASK = '••••••••';
const CF_MX_HOSTS = ['route1.mx.cloudflare.net', 'route2.mx.cloudflare.net', 'route3.mx.cloudflare.net'];

export type MailDeliveryStatus = {
  domain: string; ok: boolean; zoneOk: boolean; catchAllOk: boolean; checkedAt: number;
  zone?: string; zoneStatus?: string; error?: string;
  mx: { ok: boolean | null; hosts: string[]; missing?: string[]; foreign?: string[]; error?: string } | null;
};
type VerifiedMailDomain = ZaiMailDomain & { delivery?: MailDeliveryStatus; deliveryFingerprint?: string };
type VerifiedMailSettings = ZaiMailSettings & { domains?: VerifiedMailDomain[] };

const mailWorkerSource = mailWorkerModule as unknown as string;
const mailRevisions: Record<MailScope, number> = { zai: 0, qwenwork: 0 };
const bumpMailRevision = (scope: MailScope = currentMailScope()) => ++mailRevisions[scope];
const mailRevisionOf = (scope: MailScope = currentMailScope()) => mailRevisions[scope];
const deliveryRequests = new Map<string, number>();

export const __mailTiming = { verifyDelayMs: 2500 };

export type MailScope = 'zai' | 'qwenwork';
const mailScopeStore = new AsyncLocalStorage<MailScope>();
export function withMailScope<T>(scope: MailScope, fn: () => T): T {
  return mailScopeStore.run(scope, fn);
}
export function currentMailScope(): MailScope {
  return mailScopeStore.getStore() || 'zai';
}
const defaultWorkerName = (scope = currentMailScope()) => scope === 'qwenwork' ? 'qwen-mail' : 'zai-mail';

export function mailState(scope: MailScope = currentMailScope()): VerifiedMailSettings {
  if (scope === 'qwenwork') {
    const q = settings.qwenwork ??= { accounts: [], strategy: 'failover' };
    if (!q.mail) {
      q.mail = {
        cfAuthMode: 'token',
        workerName: 'qwen-mail',
        domains: [],
        rotateDomains: true,
        blockedDomains: [],
      };
    }
    q.mail.domains ??= [];
    q.mail.blockedDomains ??= [];
    if (!q.mail.workerName) q.mail.workerName = 'qwen-mail';
    return q.mail as VerifiedMailSettings;
  }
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
  return z.mail as VerifiedMailSettings;
}

function deliveryFingerprint(mail: VerifiedMailSettings, domain: VerifiedMailDomain): string {
  return createHash('sha256').update(JSON.stringify([
    domain.domain, domain.enabled, domain.zoneId, domain.catchAllTag, domain.routingStatus, mail.workerName, mail.cfAccountId,
    mail.cfAuthMode, mail.cfEmail, mail.cfApiToken, mail.cfGlobalKey, mail.inboxUrl, mail.inboxSecret,
  ])).digest('hex');
}

function deliveryVerified(mail: VerifiedMailSettings, domain: VerifiedMailDomain): boolean {
  return domain.delivery?.ok === true && domain.deliveryFingerprint === deliveryFingerprint(mail, domain);
}

function isDomainRouted(mail: VerifiedMailSettings, domain: VerifiedMailDomain): boolean {
  return domain.routingStatus === 'routed' || domain.routingStatus === 'active' || domain.routingStatus === 'ready' || deliveryVerified(mail, domain);
}

export function normalizeDomain(raw: unknown): string {
  return normalizeDomainPolicy(raw, zaiMailPolicy);
}

export function validDomain(domain: string): boolean {
  return validDomainPolicy(domain, zaiMailPolicy);
}

export function domainsInUse(mail = mailState()): string[] {
  const doms = (mail.domains || []).filter(d => d.enabled !== false).map(d => normalizeDomain(d.domain)).filter(Boolean);
  const routed = (mail.domains || [])
    .filter(d => d.enabled !== false && isDomainRouted(mail, d))
    .map(d => normalizeDomain(d.domain));
  const active = normalizeDomain(mail.activeDomain);
  if (mail.rotateDomains !== false) {
    return [...routed].sort((a, b) => (a === active ? -1 : b === active ? 1 : 0));
  }
  return active && doms.includes(active) ? [active] : [];
}

function blockedDomainsSet(mail = mailState()): Set<string> {
  const blocked = new Set((mail.blockedDomains || []).map(d => normalizeDomain(d)));
  if (currentMailScope() === 'zai') {
    try {
      for (const line of readFileSync(join(providerData('zai'), 'zai-generator', 'blocked_domains.txt'), 'utf8').split(/\r?\n/)) {
        if (line.trim()) blocked.add(normalizeDomain(line.split('\t')[0]));
      }
    } catch { /* no worker block ledger yet */ }
  }
  return blocked;
}

export function usableMailDomains(mail = mailState()): string[] {
  const blocked = blockedDomainsSet(mail);
  return domainsInUse(mail).filter(d => !blocked.has(d) &&
    (mail.domains || []).some(entry => normalizeDomain(entry.domain) === d && deliveryVerified(mail, entry)));
}

export function isMailReady(mail = mailState()): boolean {
  return Boolean(
    mail.inboxUrl &&
      mail.inboxSecret &&
      mail.inboxOk &&
      usableMailDomains(mail).length > 0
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
    workerName: mail.workerName || defaultWorkerName(),
    workerUrl: mail.workerUrl || '',
    inboxUrl: mail.inboxUrl || '',
    inboxSecret: mail.inboxSecret ? MASK : '',
    inboxSecretSet: Boolean(mail.inboxSecret),
    inboxOk: !!mail.inboxOk,
    domains: (mail.domains || []).map(d => ({
      domain: d.domain, enabled: d.enabled, routingStatus: d.routingStatus, zoneId: d.zoneId,
      catchAllTag: d.catchAllTag, lastCheckedAt: d.lastCheckedAt,
      delivery: d.deliveryFingerprint === deliveryFingerprint(mail, d) ? d.delivery : undefined,
    })),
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
  logEvent('warn', 'zai-mail', `Inbox marked unverified: ${scrub(reason, [])}`);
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
  if (currentMailScope() === 'zai') {
    try { unlinkSync(join(providerData('zai'), 'zai-generator', 'blocked_domains.txt')); } catch { /* no ledger yet */ }
  }
  persist();
  return [];
}

export function normalizeInboxUrl(raw: string): string {
  const res = normalizeInboxUrlPolicy(raw, zaiMailPolicy);
  if (!res.ok) throw new GatewayError(res.error, 400);
  return res.url;
}

export function isCustomInboxUrl(raw?: string): boolean {
  return isCustomInboxUrlPolicy(raw, zaiMailPolicy);
}

export function updateMailSettings(patch: Record<string, any>) {
  const previous = mailState();
  const mail: VerifiedMailSettings = { ...previous, domains: (previous.domains || []).map(d => ({ ...d })) };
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
    const u = normalizeInboxUrl(patch.inboxUrl);
    if (u !== mail.inboxUrl) mail.inboxOk = false;
    if (u) {
      mail.inboxUrl = u;
      mail.workerUrl = new URL(u).origin;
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
    const next: VerifiedMailDomain[] = [];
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
        routingStatus: prev?.routingStatus,
        zoneId: prev?.zoneId,
        catchAllTag: prev?.catchAllTag,
        lastCheckedAt: prev?.lastCheckedAt,
        delivery: prev?.delivery,
        deliveryFingerprint: prev?.deliveryFingerprint,
      });
    }
    mail.domains = next;
    if (mail.activeDomain && !seen.has(mail.activeDomain)) {
      mail.activeDomain = next[0]?.domain || '';
    } else if (!mail.activeDomain && next.length) {
      mail.activeDomain = next[0].domain;
    }
  }
  for (const domain of mail.domains || []) {
    if (domain.deliveryFingerprint !== deliveryFingerprint(mail, domain)) {
      delete domain.delivery;
      delete domain.deliveryFingerprint;
    }
  }
  if (currentMailScope() === 'qwenwork') (settings.qwenwork ??= { accounts: [], strategy: 'failover' }).mail = mail;
  else zaiState().mail = mail;
  bumpMailRevision();
  persist();
  return publicMailSettings(mail);
}

export type CfAuthOverride = {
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
  let out = msg;
  const mail = mailState();
  for (const s of [...extraSecrets, mail.cfApiToken, mail.cfGlobalKey, mail.inboxSecret]) {
    if (!s) continue;
    for (const value of [s, encodeURIComponent(s), encodeURIComponent(s).replace(/%20/g, '+')]) {
      out = out.split(value).join('[redacted]');
    }
  }
  return redactError(out, 500);
}

async function cfCall<T = any>(
  method: string,
  path: string,
  opts: { body?: any; override?: CfAuthOverride; rawBody?: BodyInit; multipart?: ZaiMailMultipartPart[] } = {}
): Promise<T> {
  const { headers, secrets } = cfHeaders(opts.override);
  const reqHeaders: Record<string, string> = { ...headers };
  const url = `${CF_API}${path}`;
  const jsonBody = opts.rawBody === undefined && !opts.multipart && opts.body !== undefined
    ? JSON.stringify(opts.body)
    : undefined;
  if (jsonBody !== undefined) {
    reqHeaders['content-type'] = 'application/json';
  }
  const sender = opts.rawBody === undefined
    ? zaiMailSender(url, 'cfApi', {
      method,
      headers: reqHeaders,
      ...(jsonBody !== undefined ? { body: jsonBody } : {}),
      ...(opts.multipart ? { multipart: opts.multipart } : {}),
    })
    : undefined;
  let body: BodyInit | undefined = opts.rawBody ?? jsonBody;
  if (!sender && opts.multipart) {
    const form = new FormData();
    for (const part of opts.multipart) {
      const blob = new Blob([part.value], { type: part.contentType || 'application/octet-stream' });
      if (part.filename) form.append(part.name, blob, part.filename);
      else form.append(part.name, blob);
    }
    body = form;
  }
  let r: Response;
  try {
    r = await selectedFetch(url, {
      method,
      headers: reqHeaders,
      body,
      signal: AbortSignal.timeout(30_000),
    }, sender);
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
    if (totalPages ? page >= totalPages : batch.length < perPage) return out;
  }
  throw new GatewayError('Cloudflare list exceeds the verification page limit; cannot verify a partial list.', 502);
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
  throw new GatewayError('Multiple Cloudflare accounts visible. Run preflight and choose the account that owns your domain.', 400);
}

/** Read-only Cloudflare checks; this does not send a message or prove public DNS propagation. */
export async function domainDeliveryStatus(rawDomain: string, override?: CfAuthOverride): Promise<MailDeliveryStatus> {
  const mail = mailState();
  const domain = normalizeDomain(rawDomain);
  const entry = mail.domains?.find(d => normalizeDomain(d.domain) === domain);
  const scope = currentMailScope();
  const reqKey = `${scope}:${domain}`;
  const fingerprint = entry ? deliveryFingerprint(mail, entry) : '';
  const revision = mailRevisionOf(scope);
  const request = (deliveryRequests.get(reqKey) || 0) + 1;
  deliveryRequests.set(reqKey, request);
  const auth: CfAuthOverride = { cfAuthMode: mail.cfAuthMode, cfApiToken: mail.cfApiToken,
    cfEmail: mail.cfEmail, cfGlobalKey: mail.cfGlobalKey, cfAccountId: mail.cfAccountId, ...override };
  const out: MailDeliveryStatus = { domain, ok: false, zoneOk: false, catchAllOk: false, mx: null, checkedAt: Date.now() };
  try {
    if (!validDomain(domain)) throw new GatewayError('Enter a valid domain name', 400);
    const zone = await findZoneForDomain(domain, auth);
    out.zone = zone.name;
    out.zoneStatus = zone.status;
    if (domain !== zone.name) throw new GatewayError(`Automatic delivery checks require the zone apex (${zone.name}); configure subdomains manually.`, 400);
    if (zone.status !== 'active') throw new GatewayError(`Cloudflare zone for ${domain} is "${zone.status || 'unknown'}". Finish nameserver delegation first.`, 400);
    const account = (override?.cfAccountId ?? mail.cfAccountId ?? '').trim().toLowerCase();
    if (account && zone.accountId !== account) throw new GatewayError('This zone does not belong to the selected Cloudflare account.', 400);
    out.zoneOk = true;
    const rule = (await cfCall<any>('GET', `/zones/${zone.id}/email/routing/rules/catch_all`, { override: auth }))?.result;
    const sem = ruleSemantics(rule);
    out.catchAllOk = sem.enabled && sem.actions.length === 1 &&
      sem.actions[0].type === 'worker' && sem.actions[0].value.length === 1 &&
      sem.actions[0].value[0] === (mail.workerName || defaultWorkerName(scope)) &&
      sem.matchers.length === 1 && sem.matchers[0].type === 'all';
    try {
      const records = await cfList<any>(`/zones/${zone.id}/dns_records?type=MX&name=${encodeURIComponent(domain)}`, auth, 100);
      const hosts = [...new Set(records.filter(r => normalizeDomain(String(r.name || '').replace(/\.$/, '')) === domain)
        .map(r => String(r.content || '').trim().replace(/\.$/, '').toLowerCase()))].sort();
      const missing = CF_MX_HOSTS.filter(h => !hosts.includes(h));
      const foreign = hosts.filter(h => !CF_MX_HOSTS.includes(h));
      const error = missing.length ? `Missing Cloudflare MX hosts: ${missing.join(', ')}. Enable Email Routing in Cloudflare.`
        : foreign.length ? `Foreign MX hosts remain: ${foreign.join(', ')}. Review them in Cloudflare; this tool will not delete existing mail destinations.` : undefined;
      out.mx = { ok: !missing.length && !foreign.length, hosts, missing, foreign, ...(error ? { error } : {}) };
    } catch (e: any) {
      out.mx = { ok: null, hosts: [], error: scrub(String(e?.message || e), []) };
    }
    out.ok = out.zoneOk && out.catchAllOk && out.mx.ok === true;
    if (!out.catchAllOk) out.error = `Catch-all is not exclusively routed to worker ${mail.workerName || defaultWorkerName(scope)}. Configure routing for this domain.`;
    else if (!out.ok) out.error = out.mx.error || 'Could not verify MX records.';
  } catch (e: any) {
    out.error = scrub(String(e?.message || e), []);
  }
  // Do not apply a late response to newer settings, or proof obtained with unsaved credentials.
  const current = mailState();
  const live = current.domains?.find(d => normalizeDomain(d.domain) === domain);
  const sameAuth = !override || (['cfAuthMode', 'cfApiToken', 'cfEmail', 'cfGlobalKey', 'cfAccountId'] as const).every(key => {
    const value = override[key];
    return value === undefined || value === MASK || value === current[key] || (!value && !current[key]);
  });
  if (live && revision === mailRevisionOf(scope) && request === deliveryRequests.get(reqKey) && fingerprint === deliveryFingerprint(current, live) && sameAuth) {
    if (out.ok) {
      if (live.routingStatus !== 'routed' && live.routingStatus !== 'active' && live.routingStatus !== 'ready') {
        live.routingStatus = 'routed';
      }
      if (!current.activeDomain) current.activeDomain = domain;
      live.delivery = out;
      live.deliveryFingerprint = deliveryFingerprint(current, live);
    } else {
      live.delivery = out;
      live.deliveryFingerprint = fingerprint;
    }
    live.lastCheckedAt = out.checkedAt;
    persist();
  }
  return out;
}

export async function mailPreflight(override?: CfAuthOverride) {
  const mail = mailState();
  const checks: { name: string; title: string; status: 'ok' | 'warn' | 'fail' | 'pending'; detail: string; fix?: string }[] = [];
  const domains = (mail.domains || []).filter(d => d.enabled !== false);
  checks.push({ name: 'domains', title: 'Signup domains', status: domains.length ? 'ok' : 'fail',
    detail: domains.length ? domains.map(d => d.domain).join(', ') : 'No enabled domain saved.', fix: domains.length ? undefined : 'Add an apex domain hosted in Cloudflare.' });
  const risky = currentMailScope() === 'zai' ? domains.filter(d => /\.ir$/i.test(d.domain) || (mail.blockedDomains || []).includes(d.domain)) : [];
  if (risky.length) checks.push({ name: 'domain-support', title: 'Z.ai domain acceptance', status: 'warn', detail: `${risky.map(d => d.domain).join(', ')} may be refused by Z.ai.`, fix: 'Use another domain for signups.' });
  let accounts: { id: string; name: string }[] = [];
  let accountId = (override?.cfAccountId ?? mail.cfAccountId ?? '').trim().toLowerCase();
  try {
    accounts = (await cfList<any>('/accounts', override)).filter(a => /^[a-f0-9]{32}$/i.test(String(a?.id)))
      .map(a => ({ id: String(a.id).toLowerCase(), name: scrub(String(a.name || 'Account'), [override?.cfApiToken || '', override?.cfGlobalKey || '']) }));
    if (!accounts.length) throw new GatewayError('No accounts visible. Include Account Settings: Read in the token.', 400);
    if (!accountId && accounts.length === 1) accountId = accounts[0].id;
    if (accountId && !accounts.some(a => a.id === accountId)) throw new GatewayError('The selected account is not visible with this credential.', 400);
    checks.push({ name: 'cloudflare', title: 'Cloudflare access', status: accountId ? 'ok' : 'fail',
      detail: accountId ? 'Account visible with this credential.' : 'Multiple accounts visible.', fix: accountId ? undefined : 'Choose an account below.' });
    if (accountId) {
      const subdomain = await cfCall<any>('GET', `/accounts/${accountId}/workers/subdomain`, { override });
      checks.push({ name: 'deployment', title: 'REST deployment', status: subdomain?.result?.subdomain ? 'ok' : 'fail',
        detail: subdomain?.result?.subdomain ? 'workers.dev is activated. No Node or Wrangler required.' : 'workers.dev is not activated.',
        fix: subdomain?.result?.subdomain ? undefined : 'Open Workers & Pages in Cloudflare once.' });
    }
  } catch (e: any) {
    checks.push({ name: 'cloudflare', title: 'Cloudflare access', status: 'fail', detail: scrub(String(e?.message || e), []), fix: 'Check the saved credential and its permissions.' });
  }
  for (const d of domains) {
    try {
      const zone = await findZoneForDomain(d.domain, override);
      const ok = zone.status === 'active' && zone.name === d.domain && (!accountId || zone.accountId === accountId);
      checks.push({ name: `zone:${d.domain}`, title: d.domain, status: ok ? 'ok' : 'fail',
        detail: ok ? 'Active apex zone in the selected account.' : 'Zone must be active, at its apex, and owned by the selected account.', fix: ok ? undefined : 'Check nameservers and account selection.' });
    } catch (e: any) { checks.push({ name: `zone:${d.domain}`, title: d.domain, status: 'fail', detail: scrub(String(e?.message || e), []) }); }
  }
  checks.push({ name: 'inbox', title: 'Verification inbox', status: mail.inboxOk ? 'ok' : mail.inboxUrl ? 'warn' : 'pending',
    detail: mail.inboxOk ? 'Saved inbox passed its last check.' : 'Deploy or test the inbox. This is separate from domain delivery.' });
  const blocking = checks.some(c => c.status === 'fail');
  return { ok: !blocking, blocking, checks, accounts, accountId, ready: isMailReady(mail),
    caveat: 'Read-only checks do not prove write permissions, public DNS propagation, or end-to-end email receipt.' };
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

export async function testWorkerInbox(rawUrl?: string, rawSecret?: string): Promise<{ ok: boolean; status?: number; count?: number; error?: string; workersDevBlocked?: boolean }> {
  const mail = mailState();
  let inboxUrl = (rawUrl || mail.inboxUrl || '').trim();
  const secret = (rawSecret && rawSecret !== MASK ? rawSecret : mail.inboxSecret || '').trim();
  const result = (value: { ok: boolean; status?: number; count?: number; error?: string; workersDevBlocked?: boolean }) => {
    const current = mailState();
    if (inboxUrl === current.inboxUrl && secret === current.inboxSecret) { current.inboxOk = value.ok; persist(); }
    return value;
  };
  if (!inboxUrl) return result({ ok: false, error: 'Worker inbox URL is not configured' });
  let parsed: URL;
  try {
    inboxUrl = normalizeInboxUrl(inboxUrl);
    parsed = new URL(inboxUrl);
  } catch (e: any) {
    return result({ ok: false, error: e instanceof GatewayError ? e.message : 'Worker inbox URL is invalid' });
  }
  if (!secret) return result({ ok: false, error: 'INBOX_SECRET is not configured - deploy the worker first' });

  let lastStatus = 0;
  let lastError = 'Inbox check failed';
  let workersDevBlocked = false;
  for (let attempt = 0; attempt < 4; attempt++) {
    try {
      const probeUrl = `${inboxUrl}?k=${encodeURIComponent(secret)}`;
      const r = await selectedFetch(probeUrl, {
        signal: AbortSignal.timeout(8_000),
        redirect: 'manual',
      }, zaiMailSender(probeUrl, 'inboxProbe'));
      workersDevBlocked = false;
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
      const detail = scrub(String(e?.message || e), [secret]);
      if (parsed.hostname.toLowerCase().endsWith('.workers.dev')) {
        workersDevBlocked = true;
        lastError = `Inbox request failed (${detail}); workers.dev is often blocked or TLS-interrupted on this network. Attach a Custom Domain (e.g. mail.yourdomain.com) to the zai-mail worker in Cloudflare, then enter https://<subdomain>/inbox under Custom domain below and test again.`;
      } else {
        workersDevBlocked = false;
        lastError = `Inbox request failed (${detail}); check that the custom domain DNS and SSL certificate are active in Cloudflare and reachable from this machine.`;
      }
    }
    if (attempt < 3 && __mailTiming.verifyDelayMs > 0) {
      await new Promise(resolve => setTimeout(resolve, __mailTiming.verifyDelayMs));
    }
  }
  return result({ ok: false, status: lastStatus || undefined, error: lastError, ...(workersDevBlocked ? { workersDevBlocked: true } : {}) });
}

export async function deployMailWorker(opts: CfAuthOverride & { workerName?: string; inboxSecret?: string } = {}) {
  const scope = currentMailScope();
  const fallbackName = defaultWorkerName(scope);
  const mail = mailState(scope);
  const initialRevision = mailRevisionOf(scope);
  const workerName = (opts.workerName || mail.workerName || fallbackName)
    .trim()
    .toLowerCase()
    .replace(/[^a-z0-9-]+/g, '-')
    .replace(/^-+|-+$/g, '') || fallbackName;

  const accountId = await resolveCfAccountId(opts);
  const subdomainRes = await cfCall<any>('GET', `/accounts/${accountId}/workers/subdomain`, { override: opts });
  const subdomain = String(subdomainRes?.result?.subdomain || '').trim();
  if (!subdomain) {
    throw new GatewayError(
      'This Cloudflare account does not have a workers.dev subdomain yet. Open Workers & Pages once in Cloudflare dashboard to activate it.',
      400
    );
  }

  const kvId = await ensureMailKvNamespace(accountId, scope === 'qwenwork' ? 'QWEN_MAIL' : 'MAIL', opts);
  const secret =
    (opts.inboxSecret && opts.inboxSecret !== MASK ? opts.inboxSecret.trim() : '') ||
    mail.inboxSecret ||
    randomBytes(24).toString('base64url');

  const multipart: ZaiMailMultipartPart[] = [
    {
      name: 'metadata',
      contentType: 'application/json',
      value: JSON.stringify({
        main_module: 'index.js',
        compatibility_date: '2025-01-01',
        bindings: [
          { type: 'kv_namespace', name: 'MAIL', namespace_id: kvId },
          { type: 'secret_text', name: 'INBOX_SECRET', text: secret },
        ],
      }),
    },
    {
      name: 'index.js',
      filename: 'index.js',
      contentType: 'application/javascript+module',
      value: mailWorkerSource,
    },
  ];

  if (initialRevision !== mailRevisionOf(scope)) throw new GatewayError('Mail settings changed while preparing deployment. Review settings and retry.', 409);

  // A failed or partially propagated redeploy must not retain an old inbox/delivery verdict.
  mail.inboxOk = false;
  for (const d of mail.domains || []) { delete d.delivery; delete d.deliveryFingerprint; }
  const deployRevision = bumpMailRevision(scope);
  persist();

  await cfCall('PUT', `/accounts/${accountId}/workers/scripts/${encodeURIComponent(workerName)}`, {
    multipart,
    override: opts,
  });

  await cfCall('POST', `/accounts/${accountId}/workers/scripts/${encodeURIComponent(workerName)}/subdomain`, {
    body: { enabled: true },
    override: opts,
  });

  const workerUrl = `https://${workerName}.${subdomain}.workers.dev`;
  const savedCustom = isCustomInboxUrl(mail.inboxUrl) ? normalizeInboxUrl(mail.inboxUrl!) : '';
  const inboxUrl = savedCustom || `${workerUrl}/inbox`;

  if (deployRevision !== mailRevisionOf(scope)) throw new GatewayError('Worker deployed, but mail settings changed during deployment. Saved settings were not replaced; review and test the inbox.', 409);

  mail.cfAccountId = accountId;
  mail.workerName = workerName;
  mail.workerUrl = workerUrl;
  mail.inboxUrl = inboxUrl;
  mail.inboxSecret = secret;
  mail.inboxOk = false;
  for (const d of mail.domains || []) { delete d.delivery; delete d.deliveryFingerprint; }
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
    ...(probe.workersDevBlocked ? { workersDevBlocked: true } : {}),
    mail: publicMailSettings(mail),
    ...(probe.ok ? {} : { error: probe.error || 'Worker deployed, waiting for edge propagation' }),
  };
}

function ruleSemantics(rule: any) {
  return ruleSemanticsPolicy(rule, zaiMailPolicy);
}

function ruleFingerprint(zoneId: string, domain: string, worker: string, rule: any): string {
  return ruleFingerprintPolicy(zoneId, domain, worker, rule, zaiMailPolicy);
}

function isDisposableRule(rule: any, expected: ReturnType<typeof ruleSemantics>): boolean {
  return isDisposableRulePolicy(rule, expected, zaiMailPolicy);
}

export async function configureEmailRouting(
  rawDomain: string,
  opts: CfAuthOverride & { replaceExisting?: boolean; confirmationFingerprint?: string } = {}
) {
  const mail = mailState();
  const domain = normalizeDomain(rawDomain);
  if (!validDomain(domain)) throw new GatewayError('Enter a valid domain name (for example, example.com)', 400);

  const routingScope = currentMailScope();
  const routingRevision = bumpMailRevision(routingScope);
  const prior = mail.domains?.find(d => normalizeDomain(d.domain) === domain);
  if (prior) { delete prior.delivery; delete prior.deliveryFingerprint; persist(); }

  const zone = await findZoneForDomain(domain, opts);
  if (domain !== zone.name) {
    throw new GatewayError(`Automatic subdomain routing is unsupported (zone apex is ${zone.name}). Route subdomains manually in Cloudflare.`, 400);
  }
  if (zone.status !== 'active') {
    throw new GatewayError(`Cloudflare zone for ${zone.name} is "${zone.status}". Complete nameserver delegation at your registrar first.`, 400);
  }

  const scope = currentMailScope();
  const worker = mail.workerName || defaultWorkerName(scope);
  const accountId = (opts.cfAccountId ?? mail.cfAccountId ?? '').trim().toLowerCase();
  if (accountId && zone.accountId !== accountId) throw new GatewayError('This zone does not belong to the selected Cloudflare account.', 400);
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
          : `An existing catch-all rule is active on this domain; confirm replacement to point it at the ${scope === 'qwenwork' ? 'QwenWork' : 'Z.ai'} mail worker.`,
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
  if (routingRevision !== mailRevisionOf(routingScope)) throw new GatewayError('Mail settings changed during routing. Review and check delivery again.', 409);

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
  code?: string | null;
  ts: number;
};

export async function fetchInboxMessages(toAddress?: string, kind?: 'link' | 'code'): Promise<InboxMessage[]> {
  const mail = mailState();
  if (!mail.inboxUrl || !mail.inboxSecret) {
    throw new GatewayError('Worker inbox URL or secret is not configured', 400);
  }
  const u = new URL(mail.inboxUrl);
  u.searchParams.set('k', mail.inboxSecret);
  if (toAddress) {
    u.searchParams.set('to', toAddress);
    if (kind) u.searchParams.set('kind', kind);
  }
  const fetchUrl = u.toString();
  const r = await selectedFetch(fetchUrl, { signal: AbortSignal.timeout(10_000), redirect: 'manual' }, zaiMailSender(fetchUrl, 'inboxFetch'));
  if (!r.ok) {
    await r.body?.cancel().catch(() => {});
    throw new GatewayError(`Worker inbox answered HTTP ${r.status}`, r.status === 401 ? 401 : 502);
  }
  const body = await r.json().catch(() => null);
  if (Array.isArray(body)) return body as InboxMessage[];
  if (body && typeof body === 'object' && !body.error && typeof body.to === 'string') {
    return [body as InboxMessage];
  }
  return [];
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
      const messages = await fetchInboxMessages(target, 'link');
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

export async function pollVerificationCode(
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
      const messages = await fetchInboxMessages(target, 'code');
      const match = messages.find(
        m => m && m.to?.toLowerCase() === target && (!since || m.ts >= since - 5_000) && typeof m.code === 'string' && /^\d{4,8}$/.test(m.code)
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
