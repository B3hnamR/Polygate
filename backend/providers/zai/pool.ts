import { createHash, randomUUID } from 'node:crypto';
import os from 'node:os';
import { models, persist, saveModel, settings, ZAI_BASE, ZAI_ID } from '../../state';
import { logEvent } from '../../logbook';
import { notify } from '../../notifications';
import type { ZaiAccount, ZaiSettings, ZaiStrategy } from '../../types';

export { ZAI_ID, ZAI_BASE };

export const ZAI_MODELS = ['GLM-5.4', 'GLM-5.3-Flash'];
export const UPSTREAM_MODEL_IDS: Record<string, string> = { 'GLM-5.4': 'glm-5.4' };
export const MODEL_CAPS: Record<string, { context: number; maxOutput: number; vision: boolean }> = {
  'GLM-5.4': { context: 1_048_576, maxOutput: 131_072, vision: true },
  'GLM-5.3-Flash': { context: 1_048_576, maxOutput: 128_000, vision: true },
};
export const DEFAULT_MAX_OUTPUT = 128_000;
export const APP_VERSION = '4.2.0';
export const WINDOW_GRACE_MS = 30_000;
export const DEFAULT_POOL_SETTINGS = {
  poolMode: 'pool' as const,
  strategy: 'round_robin' as ZaiStrategy,
  maxInFlightPerAccount: 4,
  // upstream.max_attempts (config.py:237): how many accounts one request may
  // walk before giving up. Configurable there, so it is configurable here.
  maxAttempts: 3,
  acquireWaitMs: 5000,
  cooldownSec: 30,
  blockedModelCooldownSec: 900,
  balancePollSec: 60,
  refreshLeadSec: 600,
  allowTokenRefresh: true,
  pacing: { enabled: true, minGapMs: 150, maxGapMs: 400 },
  affinityTtlMs: 600_000,
  bootstrapHarness: true,
  clientVersion: APP_VERSION,
};

export const isRetiredModel = (name: string) => name.trim().toLowerCase() === 'glm-5.3';

export function zaiState(): ZaiSettings {
  const z = (settings.zai ||= { active: '', accounts: [], poolMode: 'pool', strategy: 'round_robin' });
  if (!z.poolMode) z.poolMode = 'pool';
  if (!z.strategy) z.strategy = 'round_robin';
  return z;
}

export const zaiAccounts = () => zaiState().accounts;
export const zaiPoolMode = (): 'pool' | 'single' => zaiState().poolMode === 'single' ? 'single' : 'pool';
export const activeAccount = () => {
  const z = zaiState();
  return z.accounts.find(a => a.id === z.active && a.enabled);
};
export const label = (a: ZaiAccount) => a.name || a.email || a.id.slice(0, 8);
export const zaiBaseUrl = () => (settings.providers.find(p => p.id === ZAI_ID)?.baseUrl || ZAI_BASE).replace(/\/$/, '');

function semverOlder(a: string, b: string): boolean {
  const pa = a.split('.').map(n => Number.parseInt(n, 10));
  const pb = b.split('.').map(n => Number.parseInt(n, 10));
  if (pa.length !== 3 || pb.length !== 3 || pa.some(Number.isNaN) || pb.some(Number.isNaN)) return false;
  for (let i = 0; i < 3; i++) {
    if (pa[i] !== pb[i]) return pa[i] < pb[i];
  }
  return false;
}

export function zaiClientVersion() {
  const saved = (zaiState().clientVersion || '').trim();
  if (!saved || semverOlder(saved, APP_VERSION)) return APP_VERSION;
  return saved;
}

export function clientHeaders(
  token: string,
  deviceMid: string,
  billing: boolean,
  opts?: { sessionId?: string; anthropicBeta?: string }
): Record<string, string> {
  const ver = zaiClientVersion();
  const ua = `ZCode/${ver} ai-sdk/provider-utils/4.0.27 runtime/node.js/24`;
  const clean = token.replace(/^Bearer\s+/i, '').trim();
  const betaParts = ['mid-conversation-system-2026-04-07'];
  if (opts?.anthropicBeta) {
    for (const part of opts.anthropicBeta.split(',')) {
      const p = part.trim();
      if (p && !betaParts.includes(p)) betaParts.push(p);
    }
  }
  const h: Record<string, string> = {
    accept: '*/*',
    'accept-language': '*',
    'content-type': 'application/json',
    'http-referer': 'https://zcode.z.ai',
    'sec-fetch-mode': 'cors',
    'anthropic-version': '2023-06-01',
    'anthropic-beta': betaParts.join(','),
    authorization: 'Bearer ' + clean,
    'x-api-key': clean,
    'user-agent': ua,
    'x-client-language': Intl.DateTimeFormat().resolvedOptions().locale || 'en-US',
    'x-client-timezone': Intl.DateTimeFormat().resolvedOptions().timeZone || 'UTC',
    'x-os-category': process.platform === 'win32' ? 'windows' : process.platform === 'darwin' ? 'macos' : 'linux',
    'x-os-version': os.release(),
    'x-platform': `${process.platform}-${process.arch}`,
    'x-release-channel': 'production',
    'x-title': 'Z Code@electron',
    'x-zcode-agent': 'glm',
    'x-zcode-query-source': 'main_turn',
    'x-zcode-app-version': ver,
    'x-zcode-session-type': 'main',
    'x-query-id': randomUUID(),
    'x-request-id': randomUUID(),
    'x-zcode-trace-id': randomUUID(),
    'x-session-id': opts?.sessionId || randomUUID(),
  };
  if (billing) h['x-device-mid'] = deviceMid;
  return h;
}

// --- Quota & Balance Normalization (quota.py) ---
const ENTITLEMENT_ID_MODELS: Record<string, string> = { glm_5p4f: 'GLM-5.4-Flash', glm_5p3f: 'GLM-5.3-Flash', glm_5p4: 'GLM-5.4' };
const LEGACY_MODEL_TOKEN = /(?<![a-z0-9])(glm_5p4f|glm_5p3f|glm_5p4)(?![a-z0-9])/i;

const knownModel = (raw: unknown): string | undefined => {
  if (typeof raw !== 'string' || !raw.trim()) return undefined;
  const trimmed = raw.trim();
  if (isRetiredModel(trimmed)) return undefined;
  return ZAI_MODELS.find(m => m.toLowerCase() === trimmed.toLowerCase());
};

export function bucketModel(record: any): string | undefined {
  if (Array.isArray(record?.capabilities)) {
    for (const cap of record.capabilities) {
      if (typeof cap === 'string' && cap.startsWith('model:')) {
        const name = cap.slice(6);
        if (isRetiredModel(name)) return undefined;
        const found = knownModel(name);
        if (found) return found;
      }
    }
  }
  if (typeof record?.show_name === 'string' && isRetiredModel(record.show_name)) return undefined;
  const byName = knownModel(record?.show_name);
  if (byName) return byName;
  const ident = String(record?.entitlement_id || '').toLowerCase();
  const match = LEGACY_MODEL_TOKEN.exec(ident);
  return match ? knownModel(ENTITLEMENT_ID_MODELS[match[1]]) : undefined;
}

export function parseBalance(data: any, nowMs = Date.now()) {
  const now = nowMs / 1000;
  const plans = (Array.isArray(data?.plans) ? data.plans : []).map((x: any) => ({
    id: x.user_plan_id,
    name: String(x.name || x.plan_id || ''),
    status: String(x.status || ''),
    starts: Number(x.starts_at) || 0,
    ends: Number(x.ends_at) || 0,
    entitlements: x.entitlements,
  }));
  const active = new Set(
    plans.filter((x: any) => x.status === 'active' && (!x.starts || x.starts <= now) && (!x.ends || x.ends > now)).map((x: any) => x.id)
  );
  const quotas: Record<string, {
    remaining: number; total: number; used: number; resetsAt: number;
    startsAt?: number; pendingRemaining?: number; pendingTotal?: number; pendingStartsAt?: number;
  }> = {};
  const seen = new Set<string>();
  const add = (model: string, remaining: number, total: number, used: number, starts = 0, end = 0) => {
    const q = (quotas[model] ||= { remaining: 0, total: 0, used: 0, resetsAt: 0 });
    if (starts > now) {
      q.pendingRemaining = (q.pendingRemaining || 0) + remaining;
      q.pendingTotal = (q.pendingTotal || 0) + total;
      q.pendingStartsAt = q.pendingStartsAt ? Math.min(q.pendingStartsAt, starts * 1000) : starts * 1000;
      return;
    }
    q.remaining += remaining;
    q.total += total;
    q.used += used;
    if (end > now) q.resetsAt = q.resetsAt ? Math.min(q.resetsAt, end * 1000) : end * 1000;
  };
  for (const b of Array.isArray(data?.balances) ? data.balances : []) {
    if (!active.has(b.user_plan_id)) continue;
    if (b.entitlement_id) seen.add(b.entitlement_id);
    if ((b.expires_at && b.expires_at <= now) || (b.period_end && b.period_end <= now)) continue;
    const model = bucketModel(b);
    if (!model) continue;
    add(
      model,
      Math.max(0, Number(b.available_units ?? b.remaining_units ?? 0)),
      Number(b.total_units) || 0,
      Number(b.used_units) || 0,
      Math.max(b.starts_at || 0, b.effective_at || 0, b.period_start || 0),
      b.period_end || 0
    );
  }
  for (const x of plans) {
    if (!active.has(x.id)) continue;
    for (const ent of Array.isArray(x.entitlements) ? x.entitlements : []) {
      if (!ent || typeof ent !== 'object' || (ent.entitlement_id && seen.has(ent.entitlement_id))) continue;
      const grant = Number(ent.grant_units) || 0;
      const model = bucketModel(ent);
      if (grant <= 0 || !model) continue;
      add(model, grant, grant, 0, ent.effective_at || 0);
    }
  }
  for (const q of Object.values(quotas)) {
    if (!q.total && !q.remaining && !q.used && q.pendingStartsAt) q.startsAt = q.pendingStartsAt;
  }
  return { plans: plans.map((x: any, i: number) => ({ name: x.name, planId: data.plans[i]?.plan_id || '', status: x.status, startsAt: x.starts * 1000, endsAt: x.ends * 1000 })), quotas };
}

// --- Runtime Account Tracking & Caps ---
const inFlightCounts = new Map<string, number>();
const waiters = new Set<() => void>();
const credentialGenerations = new Map<string, number>();
let rrCursor = 0;

export const getInFlight = (id: string) => inFlightCounts.get(id) || 0;
export const getCredentialGeneration = (id: string) => credentialGenerations.get(id) || 0;
export function bumpCredentialGeneration(id: string) {
  credentialGenerations.set(id, (credentialGenerations.get(id) || 0) + 1);
}
export function credentialKey(a: ZaiAccount) {
  return `${getCredentialGeneration(a.id)}|${a.token}|${a.refreshToken || ''}|${a.expiresAt}|${a.deviceMid}`;
}
export function acquireSlot(id: string) {
  inFlightCounts.set(id, getInFlight(id) + 1);
}
export function releaseSlot(id: string) {
  const next = Math.max(0, getInFlight(id) - 1);
  if (next === 0) inFlightCounts.delete(id);
  else inFlightCounts.set(id, next);
  for (const wake of [...waiters]) wake();
}

export function recordAccountError(a: ZaiAccount, status: number, code: string, message: string, model: string) {
  if (suspendedAccount(message)) {
    a.problem = message;
    a.deathReason = 'account_suspended';
  }
  a.errorCount = (a.errorCount || 0) + 1;
  const list = (a.errorHistory ||= []);
  list.push({ ts: Date.now(), status, code: String(code || ''), message: String(message || '').slice(0, 200), model });
  if (list.length > 50) list.splice(0, list.length - 50);
}

export function suspendedAccount(message: unknown): boolean {
  if (typeof message !== 'string') return false;
  const text = message.toLowerCase();
  return text.includes('start plan has been disabled for misuse')
    || text.includes('account has been suspended for misusing the start plan');
}

export function isAccountSuspended(a: ZaiAccount): boolean {
  return suspendedAccount(a.problem) || !!a.errorHistory?.some(e => suspendedAccount(e.message));
}

export function isPlanActive(a: ZaiAccount, now = Date.now()): boolean {
  const plans = a.plans;
  if (!plans || !plans.length) return true;
  return plans.some(p => p.status === 'active' && (!p.startsAt || p.startsAt <= now) && (!p.endsAt || p.endsAt > now));
}

export function isModelEligible(a: ZaiAccount, model: string, now = Date.now()): boolean {
  if (!isPlanActive(a, now)) return false;
  const quotas = a.quotas;
  if (!quotas || !Object.keys(quotas).length) return true;
  const q = quotas[model];
  if (!q) return false;
  // A not-yet-open grant window (night-only referral grant) must NOT be routed
  // to — the upstream rejects it with "exceed quota limit". WINDOW_GRACE_MS
  // absorbs server clock skew / window boundaries: a startsAt 1-2s in the
  // future is "open now", and parking for it flashed quota errors at clients.
  const starts = q.startsAt || 0;
  if (starts > now + WINDOW_GRACE_MS) return false;
  const pendingStart = q.pendingStartsAt || 0;
  return (
    (q.remaining || 0) > 0
    || (!!q.resetsAt && q.resetsAt <= now)
    || (pendingStart > 0 && pendingStart <= now && (q.pendingRemaining || 0) > 0)
  );
}

export function isModelCapped(a: ZaiAccount, model: string, now = Date.now()): boolean {
  if (a.blocked?.[model]) return true;
  if ((a.exhausted?.[model] || 0) > now) return true;
  const cap = a.modelCaps?.[model];
  return !!(cap && cap.releaseAt > now);
}

export const isQuotaCap = (code: string) => ['WINDOW_CLOSED', 'MODEL_CAPPED', '11113', '1005', 'http_402', '402'].includes(code);
const isQuotaCapEntry = (cap?: { code?: string; message?: string }) =>
  !!cap && (isQuotaCap(cap.code || '') || /\bquota\b.*\b(exhausted|exceeded)\b/i.test(cap.message || ''));

export function capModel(a: ZaiAccount, model: string, durationMs: number, code: string, message: string, quotaOnly = false) {
  const releaseAt = Date.now() + Math.max(1000, durationMs);
  const existing = a.modelCaps?.[model];
  if (quotaOnly && existing && existing.releaseAt > Date.now() && !isQuotaCapEntry(existing)) return;
  (a.modelCaps ||= {})[model] = { code, message: message.slice(0, 240), releaseAt };
  if (quotaOnly) (a.exhausted ||= {})[model] = releaseAt;
}

export function clearQuotaCap(a: ZaiAccount, model: string) {
  if (a.exhausted?.[model]) delete a.exhausted[model];
  const cap = a.modelCaps?.[model];
  if (isQuotaCapEntry(cap)) {
    delete a.modelCaps![model];
  }
}

export type PoolAccountStatus = 'ready' | 'cooling' | 'exhausted' | 'dead';

export function isAccountPlanLost(a: ZaiAccount): boolean {
  return a.deathReason === 'plan_lost'
    || (!!a.checkedAt && a.checkedAt > 0 && !a.quotaCheckError
      && (!a.plans || !a.plans.length)
      && (!a.quotas || !Object.keys(a.quotas).length));
}

export function isAccountTrulyDead(a: ZaiAccount, now = Date.now()): boolean {
  return isAccountSuspended(a)
    || (!!a.problem && !/^Exhausted:/i.test(a.problem))
    || (!!a.expiresAt && a.expiresAt <= now)
    || (!!a.plans?.length && !isPlanActive(a, now))
    || isAccountPlanLost(a);
}

export function accountPoolState(a: ZaiAccount, now = Date.now()): PoolAccountStatus {
  if (isAccountSuspended(a)) return 'dead';
  if (!a.enabled) return 'dead';
  if (a.problem && /^Exhausted:/i.test(a.problem)) return 'exhausted';
  if (a.problem) return 'dead';
  if (a.expiresAt && a.expiresAt <= now) return 'dead';
  if (a.plans?.length && !isPlanActive(a, now)) return 'dead';
  if (isAccountPlanLost(a)) return 'dead';
  const quotas = a.quotas;
  if (quotas && Object.keys(quotas).length > 0) {
    // Same test as routing (pool.py model_eligible), so purge and selection
    // agree. A future reset or a grant window that has not opened yet keeps
    // the account; timestamps already in the past do not.
    const anyUsable = Object.entries(quotas).some(([model, q]) =>
      isModelEligible(a, model, now)
      || (q.resetsAt || 0) > now
      || (q.startsAt || 0) > now
      || ((q.pendingStartsAt || 0) > now && (q.pendingRemaining || 0) > 0)
    );
    if (!anyUsable) return 'exhausted';
  }
  if ((a.cooldownUntil && a.cooldownUntil > now) || (a.suspendedUntil && a.suspendedUntil > now)) return 'cooling';
  return 'ready';
}

export function isAccountReady(a: ZaiAccount, now = Date.now()): boolean {
  return !!a.token && accountPoolState(a, now) === 'ready';
}

// --- Conversation Affinity (affinity.py) ---
function firstUserText(payload: any): string {
  const messages = payload?.messages;
  if (!Array.isArray(messages)) return '';
  for (const m of messages) {
    if (!m || typeof m !== 'object' || m.role !== 'user') continue;
    if (typeof m.content === 'string' && m.content.trim()) return m.content.trim();
    if (Array.isArray(m.content)) {
      for (const b of m.content) {
        if (b && typeof b === 'object' && typeof b.text === 'string' && b.text.trim()) return b.text.trim();
      }
    }
  }
  return '';
}

export function affinityKeyFromPayload(payload: any, clientKeyId = '', scopeHeader = ''): string {
  if (!payload || typeof payload !== 'object') return '';
  const scope = /^[0-9a-f]{64}$/i.test(scopeHeader) ? scopeHeader.toLowerCase() : '';
  const target = payload._anthropic && typeof payload._anthropic === 'object' ? payload._anthropic : payload;
  let ident = '';
  const rawMeta = target?.metadata?.user_id;
  if (typeof rawMeta === 'string' && rawMeta.trim()) {
    ident = rawMeta.trim();
    try {
      const parsed = JSON.parse(ident);
      if (parsed && typeof parsed === 'object') {
        ident = String(parsed.session_id || parsed.conversation_id || parsed.device_id || ident).trim();
      }
    } catch { /* literal user_id */ }
  }
  if (!ident) {
    for (const f of ['conversation_id', 'session_id', 'user']) {
      if (typeof target[f] === 'string' && target[f].trim()) {
        ident = target[f].trim();
        break;
      }
    }
  }
  const kind = ident ? ['client', ident] : (() => {
    const t = firstUserText(target);
    return t ? ['prompt', t] : null;
  })();
  if (!kind) return '';
  return createHash('sha256').update(JSON.stringify([clientKeyId, scope, kind])).digest('hex').slice(0, 32);
}

class AffinityMap {
  private entries = new Map<string, { accountId: string; expiresAt: number }>();
  private capacity = 2048;
  ttlMs() { return Math.max(0, zaiState().affinityTtlMs ?? DEFAULT_POOL_SETTINGS.affinityTtlMs); }
  get(key: string): string | undefined {
    const ttl = this.ttlMs();
    if (!key || ttl <= 0) return undefined;
    const hit = this.entries.get(key);
    if (!hit) return undefined;
    if (hit.expiresAt <= Date.now()) {
      this.entries.delete(key);
      return undefined;
    }
    return hit.accountId;
  }
  set(key: string, accountId: string) {
    const ttl = this.ttlMs();
    if (!key || !accountId || ttl <= 0) return;
    if (this.entries.size >= this.capacity) {
      const first = this.entries.keys().next().value;
      if (first) this.entries.delete(first);
    }
    this.entries.set(key, { accountId, expiresAt: Date.now() + ttl });
  }
  clear() { this.entries.clear(); }
}

export const affinityMap = new AffinityMap();

// --- Edge-Block Breaker (breaker.py) ---
const EDGE_MARKERS = [
  'does not have permission to get url',
  'your client does not have permission',
  'access denied',
  'attention required! | cloudflare',
  'cf-error-details',
  'request blocked by',
];

export function looksLikeEdgeBlock(body: string | null | undefined, status = 403): boolean {
  if (!body || typeof body !== 'string') return false;
  const head = body.slice(0, 4096).toLowerCase();
  if (!/<!doctype|<html/.test(head)) return false;
  if (status === 403 && EDGE_MARKERS.some(m => head.includes(m))) return true;
  return EDGE_MARKERS.some(m => head.includes(m));
}

export class EdgeBlockBreaker {
  blockedAt = 0;
  consecutive = 0;
  lastProbeAt = 0;
  nextProbeAt = 0;
  private probeTimer?: ReturnType<typeof setTimeout>;
  private readonly BLOCK_RETRY_AFTER_S = 35;
  private readonly CLEAN_AFTER_MS = 900_000;
  private readonly PROBE_MIN_MS = 60_000;
  private readonly PROBE_MAX_MS = 1_800_000;

  isBlocked(now = Date.now()): boolean {
    if (!this.blockedAt) return false;
    if (now - this.blockedAt > this.CLEAN_AFTER_MS) {
      this.reset();
      return false;
    }
    return true;
  }

  noteEdgeBlock(body: string, status = 403, probeFn?: () => Promise<boolean>): boolean {
    if (!looksLikeEdgeBlock(body, status)) return false;
    const newEpisode = !this.isBlocked();
    this.blockedAt = Date.now();
    this.consecutive++;
    logEvent('warn', 'zai', `Upstream CDN edge block detected (HTML ${status}, #${this.consecutive}) — pausing Z.ai pool briefly`, { consecutive: this.consecutive });
    if (newEpisode) {
      notify('Z.ai edge block detected', `Upstream CDN returned an HTML block (#${this.consecutive}). Pausing briefly and probing automatically.`, 'error', 'zai-edge-block', 300_000);
    }
    if (probeFn && !this.probeTimer) this.scheduleProbe(probeFn);
    return true;
  }

  noteSuccess() {
    if (this.blockedAt) {
      logEvent('info', 'zai', `Upstream edge block lifted after ${Math.round((Date.now() - this.blockedAt) / 1000)}s`);
    }
    this.reset();
  }

  reset() {
    this.blockedAt = 0;
    this.consecutive = 0;
    this.nextProbeAt = 0;
    if (this.probeTimer) { clearTimeout(this.probeTimer); this.probeTimer = undefined; }
  }

  check(now = Date.now()): { retryInS: number; message: string } | undefined {
    if (!this.isBlocked(now)) return undefined;
    const elapsedS = Math.floor((now - this.blockedAt) / 1000);
    const retryInS = Math.max(1, this.BLOCK_RETRY_AFTER_S - (elapsedS % this.BLOCK_RETRY_AFTER_S));
    return { retryInS, message: 'Upstream edge block (IP-wide): requests would be rejected for every Z.ai account; retry shortly.' };
  }

  status() {
    const blocked = this.isBlocked();
    return {
      blocked,
      state: blocked ? 'open' : 'closed',
      consecutiveBlocks: this.consecutive,
      retryIn: blocked ? this.check()?.retryInS || 1 : 0,
      lastProbeAt: this.lastProbeAt,
      nextProbeAt: this.nextProbeAt,
    };
  }

  private scheduleProbe(probeFn: () => Promise<boolean>) {
    if (this.probeTimer) { clearTimeout(this.probeTimer); this.probeTimer = undefined; }
    const exp = Math.min(this.PROBE_MAX_MS, this.PROBE_MIN_MS * (2 ** Math.max(0, this.consecutive - 1)));
    const waitMs = Math.round(exp * (0.75 + Math.random() * 0.5));
    this.nextProbeAt = Date.now() + waitMs;
    this.probeTimer = setTimeout(async () => {
      this.probeTimer = undefined;
      if (!this.isBlocked()) return;
      this.lastProbeAt = Date.now();
      try {
        const ok = await probeFn();
        if (ok) { this.noteSuccess(); return; }
      } catch { /* stay open */ }
      if (this.isBlocked()) this.scheduleProbe(probeFn);
    }, waitMs);
    this.probeTimer.unref?.();
  }
}

export const edgeBreaker = new EdgeBlockBreaker();

// --- Account Selection & Acquisition ---
function pickFromCandidates(eligible: ZaiAccount[], model: string, strategy: ZaiStrategy): ZaiAccount {
  if (eligible.length === 1) return eligible[0];
  switch (strategy) {
    case 'least_in_flight':
      return [...eligible].sort((a, b) => getInFlight(a.id) - getInFlight(b.id) || (a.lastUsed || 0) - (b.lastUsed || 0))[0];
    case 'lru':
      return [...eligible].sort((a, b) => (a.lastUsed || 0) - (b.lastUsed || 0) || getInFlight(a.id) - getInFlight(b.id))[0];
    case 'quota_aware':
      return [...eligible].sort((a, b) => {
        const ra = a.quotas?.[model]?.remaining ?? Number.MAX_SAFE_INTEGER;
        const rb = b.quotas?.[model]?.remaining ?? Number.MAX_SAFE_INTEGER;
        return rb - ra || getInFlight(a.id) - getInFlight(b.id) || (a.lastUsed || 0) - (b.lastUsed || 0);
      })[0];
    case 'drain_first':
      return [...eligible].sort((a, b) => {
        const qa = a.quotas?.[model], qb = b.quotas?.[model];
        const ra = qa?.remaining ?? Number.MAX_SAFE_INTEGER;
        const rb = qb?.remaining ?? Number.MAX_SAFE_INTEGER;
        const ea = qa?.resetsAt || Number.MAX_SAFE_INTEGER;
        const eb = qb?.resetsAt || Number.MAX_SAFE_INTEGER;
        return ra - rb || ea - eb || getInFlight(a.id) - getInFlight(b.id) || (a.lastUsed || 0) - (b.lastUsed || 0);
      })[0];
    case 'round_robin':
    default: {
      const idx = rrCursor++ % eligible.length;
      return eligible[idx];
    }
  }
}

export function eligibleAccounts(model: string, excludeIds?: Set<string>, now = Date.now()): ZaiAccount[] {
  const mode = zaiPoolMode();
  if (mode === 'single') {
    const a = activeAccount();
    if (!a || excludeIds?.has(a.id)) return [];
    if (!isAccountReady(a, now) || !isModelEligible(a, model, now) || isModelCapped(a, model, now)) return [];
    return [a];
  }
  return zaiAccounts().filter(a => {
    if (excludeIds?.has(a.id)) return false;
    if (!isAccountReady(a, now)) return false;
    if (!isModelEligible(a, model, now)) return false;
    if (isModelCapped(a, model, now)) return false;
    return true;
  });
}

export async function acquireZaiAccount(
  model: string,
  opts?: { affinityKey?: string; excludeIds?: Set<string>; signal?: AbortSignal }
): Promise<{ account: ZaiAccount; release: () => void } | undefined> {
  const z = zaiState();
  const mode = zaiPoolMode();
  if (mode === 'single') {
    const a = activeAccount();
    if (!a || isAccountSuspended(a)) return undefined;
    a.lastUsed = Date.now();
    acquireSlot(a.id);
    return { account: a, release: () => releaseSlot(a.id) };
  }
  const maxInFlight = Math.max(0, z.maxInFlightPerAccount ?? DEFAULT_POOL_SETTINGS.maxInFlightPerAccount);
  const waitMs = Math.max(0, z.acquireWaitMs ?? DEFAULT_POOL_SETTINGS.acquireWaitMs);
  const deadline = Date.now() + waitMs;

  for (;;) {
    const now = Date.now();
    const candidates = eligibleAccounts(model, opts?.excludeIds, now);
    if (!candidates.length) return undefined;
    const withSlot = maxInFlight > 0 ? candidates.filter(a => getInFlight(a.id) < maxInFlight) : candidates;
    if (withSlot.length) {
      let chosen: ZaiAccount | undefined;
      if (opts?.affinityKey) {
        const preferredId = affinityMap.get(opts.affinityKey);
        if (preferredId) chosen = withSlot.find(a => a.id === preferredId);
      }
      if (!chosen) chosen = pickFromCandidates(withSlot, model, z.strategy || 'round_robin');
      chosen.lastUsed = now;
      acquireSlot(chosen.id);
      if (opts?.affinityKey) affinityMap.set(opts.affinityKey, chosen.id);
      return { account: chosen, release: () => releaseSlot(chosen.id) };
    }
    if (Date.now() >= deadline) return undefined;
    await new Promise<void>(resolve => {
      const rem = Math.max(10, deadline - Date.now());
      let done = false;
      const finish = () => {
        if (done) return;
        done = true;
        clearTimeout(t);
        waiters.delete(finish);
        opts?.signal?.removeEventListener('abort', finish);
        resolve();
      };
      const t = setTimeout(finish, Math.min(rem, 250));
      waiters.add(finish);
      opts?.signal?.addEventListener('abort', finish, { once: true });
    });
    if (opts?.signal?.aborted) return undefined;
  }
}

export function unavailableReason(model: string, now = Date.now()): { status: number; message: string; retryAfter?: number } {
  const accounts = zaiPoolMode() === 'single' ? zaiAccounts().filter(a => a.id === zaiState().active) : zaiAccounts();
  if (!accounts.length) {
    if (zaiPoolMode() === 'single' && zaiAccounts().length) return { status: 503, message: 'No active Z.ai account is selected. Select an account under Providers → Z.ai (ZCode).' };
    return { status: 503, message: 'No Z.ai accounts are configured. Import or sign in under Providers → Z.ai (ZCode).' };
  }
  const enabled = accounts.filter(a => a.enabled);
  if (!enabled.length) {
    return { status: 503, message: 'All Z.ai accounts are switched off.' };
  }
  const ready = enabled.filter(a => isAccountReady(a, now));
  const eligible = ready.filter(a => isModelEligible(a, model, now) && !isModelCapped(a, model, now));
  if (eligible.length) {
    const maxInFlight = Math.max(0, zaiState().maxInFlightPerAccount ?? DEFAULT_POOL_SETTINGS.maxInFlightPerAccount);
    const busy = maxInFlight > 0 && eligible.every(a => getInFlight(a.id) >= maxInFlight);
    return { status: 503, message: busy
      ? `All eligible Z.ai accounts for ${model} are at max in-flight capacity.`
      : `Z.ai capacity for ${model} became available; retry the request.`, retryAfter: 1 };
  }
  const cooling = enabled.filter(a => !!a.token && accountPoolState(a, now) === 'cooling'
    && isModelEligible(a, model, now) && !isModelCapped(a, model, now));
  if (cooling.length) {
    const releaseAt = Math.min(...cooling.map(a => Math.max(a.cooldownUntil || 0, a.suspendedUntil || 0)));
    return { status: 503, message: `Eligible Z.ai accounts for ${model} are cooling down.`, retryAfter: Math.max(1, Math.ceil((releaseAt - now) / 1000)) };
  }
  const usable = enabled.filter(a => !!a.token && accountPoolState(a, now) !== 'dead');
  const capped = usable.filter(a => isModelEligible(a, model, now) && isModelCapped(a, model, now));
  if (capped.length) {
    const releases = capped.filter(a => !a.blocked?.[model]).map(a => Math.max(a.exhausted?.[model] || 0, a.modelCaps?.[model]?.releaseAt || 0, a.cooldownUntil || 0, a.suspendedUntil || 0)).filter(t => t > now);
    return { status: releases.length ? 429 : 403, message: `Z.ai accounts with ${model} quota are capped for this model.`,
      ...(releases.length ? { retryAfter: Math.max(1, Math.ceil((Math.min(...releases) - now) / 1000)) } : {}) };
  }
  const releases = usable.flatMap(a => {
    const q = a.quotas?.[model];
    if (!q) return [];
    return [q.remaining <= 0 ? q.resetsAt : 0, (q.startsAt || 0) > now + WINDOW_GRACE_MS ? q.startsAt! : 0,
      (q.pendingRemaining || 0) > 0 ? q.pendingStartsAt || 0 : 0].filter(t => t > now);
  });
  if (releases.length) {
    return { status: 429, message: `No Z.ai quota bucket for ${model} is open with remaining quota; waiting for a reset or grant window.`,
      retryAfter: Math.max(1, Math.ceil((Math.min(...releases) - now) / 1000)) };
  }
  if (!ready.length) return { status: 503, message: 'No usable Z.ai account is currently available in the pool. Check account status under Providers → Z.ai (ZCode).' };
  return { status: 503, message: `No usable Z.ai account has an available quota bucket for ${model}.` };
}

// --- Availability Matrix & Aggregate Pool Metrics (availability.py) ---
export function availabilityMatrix(now = Date.now()) {
  const accounts = zaiAccounts();
  const byModel: Record<string, {
    model: string; totalAccounts: number; knownAccounts: number; availableOn: number; cooling: number; capped: number;
    noEntitlement: number; noCredit: number; unavailable: number;
    knownRemaining: number; knownTotal: number; quotaEligibleEstimate: number; nextReleaseAt: number;
    perAccount: { id: string; label: string; status: string; remaining?: number; total?: number; resetsAt?: number; capReason?: string; releaseAt?: number }[];
  }> = {};

  for (const model of ZAI_MODELS) {
    const entry = {
      model, totalAccounts: accounts.length, knownAccounts: 0, availableOn: 0, cooling: 0, capped: 0,
      noEntitlement: 0, noCredit: 0, unavailable: 0,
      knownRemaining: 0, knownTotal: 0, quotaEligibleEstimate: 0, nextReleaseAt: 0,
      perAccount: [] as any[],
    };
    for (const a of accounts) {
      const q = a.quotas?.[model];
      const poolSt = accountPoolState(a, now);
      let status = 'available';
      let capReason = '';
      let releaseAt = 0;

      if (!a.enabled || poolSt === 'dead') {
        status = 'unavailable';
        entry.unavailable++;
        capReason = a.problem || (a.enabled ? 'Plan inactive or token expired' : 'Disabled');
      } else if (poolSt === 'exhausted') {
        status = 'no_credit';
        entry.noCredit++;
        capReason = 'All quotas exhausted';
      } else if (poolSt === 'cooling') {
        status = 'cooling';
        entry.cooling++;
        releaseAt = Math.max(a.cooldownUntil || 0, a.suspendedUntil || 0);
      } else if (a.blocked?.[model]) {
        status = 'capped';
        entry.capped++;
        capReason = a.blocked[model].message || 'Blocked by Z.ai';
      } else if ((a.exhausted?.[model] || 0) > now) {
        status = 'no_credit';
        entry.noCredit++;
        releaseAt = a.exhausted![model];
        capReason = 'Daily quota exhausted';
      } else if (a.modelCaps?.[model] && a.modelCaps[model].releaseAt > now) {
        const cap = a.modelCaps[model];
        if (isQuotaCapEntry(cap)) {
          status = 'no_credit';
          entry.noCredit++;
        } else {
          status = 'capped';
          entry.capped++;
        }
        releaseAt = cap.releaseAt;
        capReason = cap.message || cap.code;
      } else if (a.quotas && Object.keys(a.quotas).length && !q) {
        status = 'no_entitlement';
        entry.noEntitlement++;
        capReason = 'Not in active plan';
      } else if (q && (q.startsAt || 0) > now + WINDOW_GRACE_MS) {
        status = 'capped';
        entry.capped++;
        releaseAt = q.startsAt!;
        capReason = 'Grant window not open yet';
      } else if (q && !isModelEligible(a, model, now)) {
        status = 'no_credit';
        entry.noCredit++;
        releaseAt = q.resetsAt || 0;
        capReason = 'Daily quota exhausted';
      } else {
        entry.availableOn++;
      }

      if (q) {
        entry.knownAccounts++;
        entry.knownRemaining += Math.max(0, q.remaining || 0);
        entry.knownTotal += Math.max(0, q.total || 0);
        if (status === 'available' && (q.remaining || 0) > 0) entry.quotaEligibleEstimate += q.remaining;
      }
      if (releaseAt > now && (!entry.nextReleaseAt || releaseAt < entry.nextReleaseAt)) {
        entry.nextReleaseAt = releaseAt;
      }
      entry.perAccount.push({
        id: a.id, label: label(a), status,
        ...(q ? { remaining: q.remaining, total: q.total, resetsAt: q.resetsAt } : {}),
        ...(capReason ? { capReason } : {}),
        ...(releaseAt ? { releaseAt } : {}),
      });
    }
    byModel[model] = entry;
  }

  const ready = accounts.filter(a => accountPoolState(a, now) === 'ready').length;
  const cooling = accounts.filter(a => accountPoolState(a, now) === 'cooling').length;
  const exhausted = accounts.filter(a => accountPoolState(a, now) === 'exhausted').length;
  const dead = accounts.filter(a => accountPoolState(a, now) === 'dead').length;
  const paused = accounts.filter(a => !a.enabled).length;
  const withPlan = accounts.filter(a => !!a.plans?.length && isPlanActive(a, now)).length;
  const blocked = accounts.filter(a =>
    Object.keys(a.blocked || {}).length > 0
    || Object.values(a.modelCaps || {}).some(c => c.releaseAt > now && !isQuotaCapEntry(c)),
  ).length;
  const quotaLimited = accounts.filter(a => {
    const st = accountPoolState(a, now);
    if (st === 'exhausted' || st === 'dead') return false;
    const hasExhaustedFlag = Object.values(a.exhausted || {}).some(t => t > now);
    const hasQuotaCap = Object.values(a.modelCaps || {}).some(c => c.releaseAt > now && isQuotaCapEntry(c));
    const hasZeroBucket = Object.entries(a.quotas || {}).some(([m, q]) => (q.total || 0) > 0 && !isModelEligible(a, m, now));
    return hasExhaustedFlag || hasQuotaCap || hasZeroBucket;
  }).length;
  const inFlightTotal = accounts.reduce((sum, a) => sum + getInFlight(a.id), 0);
  return {
    poolMode: zaiPoolMode(),
    strategy: zaiState().strategy || 'round_robin',
    total: accounts.length,
    ready,
    cooling,
    exhausted,
    dead,
    paused,
    withPlan,
    blocked,
    quotaLimited,
    inFlightTotal,
    counts: { total: accounts.length, ready, cooling, exhausted, dead },
    breaker: edgeBreaker.status(),
    models: byModel,
  };
}

export function purgeDrainedAccounts(includeDead = false, reviewed?: Set<string>): { removed: number; count: number; ids: string[]; unknownStateKept: number } {
  const z = zaiState();
  const now = Date.now();
  const removedIds: string[] = [];
  let unknownStateKept = 0;
  z.accounts = z.accounts.filter(a => {
    const st = accountPoolState(a, now);
    const drop = (!reviewed || reviewed.has(a.id)) && (isAccountSuspended(a) || st === 'exhausted' || (includeDead && isAccountTrulyDead(a, now)));
    if (drop) {
      removedIds.push(a.id);
      if (z.active === a.id) z.active = '';
    } else if (!a.checkedAt && (!a.quotas || !Object.keys(a.quotas).length) && (!a.plans || !a.plans.length)) {
      unknownStateKept++;
    }
    return !drop;
  });
  if (!z.active && z.accounts.length) z.active = z.accounts.find(a => a.enabled)?.id || '';
  if (removedIds.length) persist();
  return { removed: removedIds.length, count: removedIds.length, ids: removedIds, unknownStateKept };
}

export function usableAccountPassword(value: unknown): value is string {
  return typeof value === 'string' && !!value && !/[\s\x00-\x1f\x7f]/.test(value)
    && !/^(?:manual[-_]invite|unknown|none|null|n\/a|na|unavailable|placeholder|<password>|-)$/i.test(value);
}

export function exportAllAccounts(opts: { includePassword?: boolean } = {}) {
  return {
    format: 'autozcoder-accounts',
    version: 1,
    exported_at: new Date().toISOString(),
    accounts: zaiAccounts().map(a => ({
      format: 'autozcoder-account',
      version: 1,
      account_id: a.id,
      email: a.email,
      name: a.name,
      device_mid: a.deviceMid,
      access_token: a.token,
      expires_at_ms: a.expiresAt,
      ...(a.refreshToken ? { refresh_token: a.refreshToken } : {}),
      ...(a.refreshCookie ? { refresh_cookie: a.refreshCookie } : {}),
      ...(opts.includePassword !== false && usableAccountPassword(a.password) ? { password: a.password } : {}),
      ...(a.clientId ? { client_id: a.clientId } : {}),
      ...(a.issuer ? { issuer: a.issuer } : {}),
    })),
  };
}

export function freshZaiModels() {
  for (const m of models.values()) {
    if (m.providerId === ZAI_ID && m.state === 'cooldown') {
      m.state = 'unchecked';
      m.cooldownUntil = 0;
      m.error = '';
      saveModel(m);
    }
  }
}
