import {deepaiSender, nativeSender, type DeepaiOperation} from '../native-transport';
import { settings, persist, redactError, deepaiPolicy, DEEPAI_ID, DEEPAI_BASE } from '../../state';
import {
  ERROR_STALE_MS,
  ZERO_QUOTA_STALE_MS,
  accountDegradedPolicy,
  accountReadyPolicy,
  hasQuotaPolicy,
  isTransientErrorPolicy,
} from './policy';
import { networkFetch, routeForProvider } from '../../transport';
import { cancellable } from '../../cancel';
import {
  DEEPAI_APP_VERSION,
  DEEPAI_DEFAULT_LANE,
  PROCESS_INSTANCE,
  machineFingerprintFor,
  newMachineUuid,
} from './machine';
import { proofCheckIn } from './proof';
import { effectiveContextWindow } from './shape';
import type { DeepaiAccount, DeepaiAllowance, DeepaiSettings, Provider } from '../../types';

export const DEEPAI_ALT_ORIGIN = 'https://api2.deepai.org';
export const DEEPAI_PATH_PREFIX = '/deepai_code';
export { ERROR_STALE_MS, ZERO_QUOTA_STALE_MS };
export const CHECKIN_MIN_GAP_MS = 30_000;
export const CHECKIN_DEFAULT_SEC = 300;
export const CHECKIN_ATTEMPT_BUDGET_MS = 10_000;
export const CHECKIN_REFUSED_LOCK_MS = 6 * 3600_000;
export const THEOS_FALLBACK_QUOTA_LOCK_MS = 6 * 3600_000;
export const WARM_CHECKIN_BUDGET_MS = 20_000;
export const GUARD_INTERVAL_MS = 5 * 60_000;
export const GUARD_STALE_MS = 6 * 3600_000;
export const GUARD_BATCH = 24;
export const STICKY_TTL_MS = 30 * 60_000;
export const ADMISSION_WAIT_MS = 2000;
export const ADMISSION_POLL_MS = 50;

export const DEFAULT_DEEPAI_SETTINGS: Omit<DeepaiSettings, 'accounts'> = {
  origin: '',
  lane: '',
  detectedLane: '',
  checkInBudgetMs: CHECKIN_ATTEMPT_BUDGET_MS,
  maxRetries: 2,
  maxInFlightPerAccount: 0,
  contextBodyBytes: 196608,
  bodyCapMode: 'warn',
  presetDesktopShape: false,
  proofMode: 'off',
  proofHelper: '',
  requestTimeoutMs: 120000,
};

export type DeepaiModelMeta = {
  id: string;
  name: string;
  api: string;
  reasoning: boolean;
  input: string[];
  contextWindow: number;
  effectiveContext: number;
  maxTokens: number;
  premier: boolean;
  theosPerRequest: string;
  available: boolean;
};

export const FALLBACK_DEEPAI_MODEL: DeepaiModelMeta = {
  id: 'glm-5.3-flash',
  name: 'GLM 5.3 Flash',
  api: 'openai-completions',
  reasoning: true,
  input: ['text', 'image'],
  contextWindow: 320000,
  effectiveContext: effectiveContextWindow('glm-5.3-flash', 320000),
  maxTokens: 131072,
  premier: false,
  theosPerRequest: '0',
  available: true,
};

const PROCESS_STARTED_AT = Date.now();
const CHECKIN_NONCE_RE = /^[0-9a-f]{32}$/;

let rrCursor = 0;
const inFlight = new Map<string, number>();
const lastRelayAt = new Map<string, number>();
const stickyAffinity = new Map<string, { accountId: string; updatedAt: number }>();
const inFlightChecks = new Map<string, Promise<boolean>>();
const probingAccounts = new Set<string>();
const warmCooldown = new Map<string, { fails: number; until: number }>();
let catalogMeta = new Map<string, DeepaiModelMeta>();

export function deepaiState(): DeepaiSettings {
  if (!settings.deepai || !Array.isArray(settings.deepai.accounts)) {
    settings.deepai = { ...DEFAULT_DEEPAI_SETTINGS, accounts: [], ...(settings.deepai || {}) };
    if (!Array.isArray(settings.deepai.accounts)) settings.deepai.accounts = [];
  }
  return settings.deepai;
}

export function deepaiProvider(): Provider | undefined {
  return settings.providers.find(p => p.id === DEEPAI_ID || p.kind === 'deepai');
}

export function deepaiAccounts(): DeepaiAccount[] {
  return deepaiState().accounts;
}

export function deepaiOrigin(): string {
  const configured = ((deepaiState().origin || '').trim() || (deepaiProvider()?.baseUrl || '').trim() || DEEPAI_BASE).replace(/\/+$/, '');
  if (!configured) return DEEPAI_BASE;
  try {
    const u = new URL(configured);
    if (u.protocol === 'http:' || u.protocol === 'https:') return u.toString().replace(/\/+$/, '');
  } catch { /* fall back */ }
  return DEEPAI_BASE;
}

export function deepaiOAuthOrigin(): string {
  const origin = deepaiOrigin();
  const lower = origin.toLowerCase();
  if (lower === DEEPAI_BASE || lower === DEEPAI_ALT_ORIGIN) return DEEPAI_BASE;
  return origin;
}

export function deepaiLane(): string {
  const s = deepaiState();
  const explicit = (s.lane || '').trim();
  if (explicit) return explicit;
  const detected = (s.detectedLane || '').trim();
  if (detected) return detected;
  return DEEPAI_DEFAULT_LANE;
}

export function deepaiModelUrl(subPath: string): string {
  return `${deepaiOrigin()}${DEEPAI_PATH_PREFIX}${subPath.startsWith('/') ? subPath : `/${subPath}`}`;
}

export function deepaiRootUrl(subPath: string): string {
  return `${deepaiOrigin()}${subPath.startsWith('/') ? subPath : `/${subPath}`}`;
}

export function deepaiRouteId(explicitRouteId?: string): string {
  if (explicitRouteId) return explicitRouteId;
  const p = deepaiProvider();
  if (p) {
    try { return routeForProvider(p, '', true).id; } catch { /* fall back */ }
  }
  return settings.routeId || 'direct';
}

export function setDeepaiCatalogMeta(list: DeepaiModelMeta[]) {
  const next = new Map<string, DeepaiModelMeta>();
  for (const m of list) next.set(m.id, m);
  catalogMeta = next;
}

export function getDeepaiModelMeta(upstreamId: string): DeepaiModelMeta | undefined {
  return catalogMeta.get(upstreamId);
}

export function modelRequiresQuota(upstreamId: string): boolean {
  const meta = getDeepaiModelMeta(upstreamId);
  if (!meta) return false;
  const cost = Number(meta.theosPerRequest);
  if (Number.isFinite(cost) && cost > 0) return true;
  if (meta.theosPerRequest && !['0', '0.0', '0.00', ''].includes(meta.theosPerRequest.trim())) return true;
  return !!meta.premier;
}

export function maskApiKeyHint(key: string): string {
  const trimmed = (key || '').trim();
  if (trimmed.length < 12) return '••••';
  return `${trimmed.slice(0, 4)}…${trimmed.slice(-4)}`;
}

export function parseRefreshAt(raw?: string): number {
  const s = (raw || '').trim();
  if (!s) return 0;
  const normalized = /z$|[+-]\d{2}:?\d{2}$/i.test(s) ? s : `${s}Z`;
  const ms = Date.parse(normalized);
  return Number.isFinite(ms) ? ms : 0;
}

export function isDailyQuotaText(text: string): boolean {
  return text.toLowerCase().includes('too many requests today');
}

export type ParsedDeepaiError = {
  status: number;
  code: string;
  message: string;
  refreshAt?: string;
  isWafHtml: boolean;
};

export function looksLikeHtmlBody(text: string, contentType = ''): boolean {
  if (contentType.toLowerCase().includes('text/html')) return true;
  const head = text.trimStart().slice(0, 256).toLowerCase();
  return head.startsWith('<!doctype html') || head.startsWith('<html') || head.includes('<title>403 forbidden</title>') || head.includes('cf-error-details');
}

export function parseDeepaiErrorResponse(status: number, bodyText: string, contentType = ''): ParsedDeepaiError {
  const isWafHtml = looksLikeHtmlBody(bodyText, contentType);
  let code = '';
  let message = '';
  let refreshAt: string | undefined;
  try {
    const parsed: any = JSON.parse(bodyText);
    const err = parsed?.error && typeof parsed.error === 'object' ? parsed.error : parsed;
    code = String(err?.code || err?.type || parsed?.code || '').trim().toLowerCase();
    message = String(err?.message || parsed?.detail || parsed?.message || '').trim();
    if (typeof err?.refresh_at === 'string') refreshAt = err.refresh_at;
    else if (typeof parsed?.refresh_at === 'string') refreshAt = parsed.refresh_at;
  } catch { /* non-JSON body */ }
  if (!message) {
    message = isWafHtml ? `Upstream WAF/HTML response (HTTP ${status})` : redactError(bodyText.replace(/\s+/g, ' ').trim(), 240) || `HTTP ${status}`;
  }
  return { status, code, message, refreshAt, isWafHtml };
}

export function isTransientDeepaiError(status: number, bodyText = '', code = ''): boolean {
  return isTransientErrorPolicy(
    { status, code, dailyQuota: isDailyQuotaText(bodyText) },
    deepaiPolicy,
  );
}

export function accountReady(a: DeepaiAccount | undefined, now = Date.now()): boolean {
  return accountReadyPolicy(
    {
      present: Boolean(a),
      enabled: Boolean(a?.enabled),
      status: a?.status || '',
      quotaUntil: a?.quotaUntil ?? null,
      lastErrAt: a?.lastErrAt ?? null,
      now,
    },
    deepaiPolicy,
  );
}

export function accountDegraded(a: DeepaiAccount | undefined, now = Date.now()): boolean {
  return accountDegradedPolicy(
    {
      present: Boolean(a),
      enabled: Boolean(a?.enabled),
      status: a?.status || '',
      lastErrAt: a?.lastErrAt ?? null,
      now,
    },
    deepaiPolicy,
  );
}

export function parseBalanceValue(a: DeepaiAccount): number | undefined {
  if (a.theos?.balance !== undefined && a.theos.balance !== '') {
    const parsed = Number(String(a.theos.balance).trim());
    if (Number.isFinite(parsed)) return parsed;
  }
  if (typeof a.theos?.remaining === 'number' && Number.isFinite(a.theos.remaining)) {
    return a.theos.remaining;
  }
  return undefined;
}

export function hasQuota(a: DeepaiAccount | undefined, now = Date.now()): boolean {
  const val = a && a.theos?.enabled ? parseBalanceValue(a) : undefined;
  const refreshMs = val !== undefined && val < 0 && a?.theos ? parseRefreshAt(a.theos.refreshAt) : 0;
  return hasQuotaPolicy(
    {
      present: Boolean(a),
      theosEnabled: Boolean(a?.theos?.enabled),
      balance: val ?? null,
      refreshMs: refreshMs || null,
      checkedAt: a?.theos?.checkedAt ?? null,
      now,
    },
    deepaiPolicy,
  );
}

export function accountEligible(a: DeepaiAccount | undefined, group = '', now = Date.now()): boolean {
  if (!a || !a.enabled || a.status === 'blocked') return false;
  if (a.quotaUntil && a.quotaUntil > now) return false;
  const g = group.trim().toLowerCase();
  if (g && (a.group || 'default').trim().toLowerCase() !== g) return false;
  return true;
}

export function inFlightCount(accountId: string): number {
  return inFlight.get(accountId) || 0;
}

export function accountCanTakeSlot(a: DeepaiAccount): boolean {
  const cap = deepaiState().maxInFlightPerAccount ?? 0;
  if (cap <= 0) return true;
  return inFlightCount(a.id) < cap;
}

export function acquireAccountSlot(accountId: string): boolean {
  const a = deepaiAccounts().find(x => x.id === accountId);
  if (!a || !accountCanTakeSlot(a)) return false;
  inFlight.set(accountId, inFlightCount(accountId) + 1);
  return true;
}

export function releaseAccountSlot(accountId: string) {
  const n = inFlightCount(accountId);
  if (n <= 1) inFlight.delete(accountId);
  else inFlight.set(accountId, n - 1);
}

export function hasFreeAccountSlot(group = '', requireQuota = false, exclude?: Set<string>, now = Date.now()): boolean {
  return deepaiAccounts().some(a =>
    accountEligible(a, group, now)
    && (!requireQuota || hasQuota(a, now))
    && (!exclude || !exclude.has(a.id))
    && accountCanTakeSlot(a),
  );
}

export function getStickyAccountId(affinity?: string, now = Date.now()): string {
  const key = (affinity || '').trim();
  if (!key) return '';
  const hit = stickyAffinity.get(key);
  if (!hit) return '';
  if ((now - hit.updatedAt) > STICKY_TTL_MS) {
    stickyAffinity.delete(key);
    return '';
  }
  return hit.accountId;
}

export function bindStickyAccount(affinity: string | undefined, accountId: string, now = Date.now()) {
  const key = (affinity || '').trim();
  if (!key || !accountId) return;
  if (stickyAffinity.size > 4096) {
    for (const [k, v] of stickyAffinity) {
      if ((now - v.updatedAt) > STICKY_TTL_MS) stickyAffinity.delete(k);
    }
    if (stickyAffinity.size > 4096) stickyAffinity.clear();
  }
  stickyAffinity.set(key, { accountId, updatedAt: now });
}

export function dropStickyAccount(affinity: string | undefined, accountId: string) {
  const key = (affinity || '').trim();
  if (!key) return;
  const hit = stickyAffinity.get(key);
  if (hit && hit.accountId === accountId) stickyAffinity.delete(key);
}

export function pickDeepaiAccount(opts: {
  exclude?: Set<string>;
  group?: string;
  affinity?: string;
  requireQuota?: boolean;
  preferAccountId?: string;
  now?: number;
} = {}): { account?: DeepaiAccount; hasEligible: boolean; allBusy: boolean } {
  const now = opts.now ?? Date.now();
  const group = (opts.group || '').trim();
  const exclude = opts.exclude;
  const requireQuota = !!opts.requireQuota;
  const accts = deepaiAccounts();

  const eligibleList = accts.filter(a =>
    accountEligible(a, group, now)
    && (!requireQuota || hasQuota(a, now))
    && (!exclude || !exclude.has(a.id)),
  );
  if (!eligibleList.length) {
    return { hasEligible: false, allBusy: false };
  }

  const slotList = eligibleList.filter(accountCanTakeSlot);
  if (!slotList.length) {
    return { hasEligible: true, allBusy: true };
  }

  const preferredId = opts.preferAccountId || getStickyAccountId(opts.affinity, now);
  if (preferredId) {
    const pinned = slotList.find(a => a.id === preferredId);
    const healthyExists = slotList.some(a => a.status === 'ok');
    if (pinned && (opts.preferAccountId || pinned.status !== 'error' || !healthyExists)) {
      return { account: pinned, hasEligible: true, allBusy: false };
    }
  }

  const scan = (candidates: DeepaiAccount[], needQuota: boolean): DeepaiAccount | undefined => {
    if (!candidates.length) return undefined;
    const pool = needQuota ? candidates.filter(a => hasQuota(a, now)) : candidates;
    if (!pool.length) return undefined;
    const n = accts.length;
    const rot = ((rrCursor % n) + n) % n;
    let best: DeepaiAccount | undefined;
    let bestIdx = -1;
    const poolSet = new Set(pool.map(a => a.id));
    for (let i = 0; i < n; i++) {
      const idx = (rot + i) % n;
      const a = accts[idx];
      if (!poolSet.has(a.id)) continue;
      const fails = a.failures || 0;
      if (!best || fails < (best.failures || 0)) {
        best = a;
        bestIdx = idx;
      }
      if (fails === 0) {
        rrCursor = (idx + 1) % n;
        return a;
      }
    }
    if (bestIdx >= 0) rrCursor = (bestIdx + 1) % n;
    return best;
  };

  const picked = scan(slotList, true) ?? (requireQuota ? undefined : scan(slotList, false));
  return { account: picked, hasEligible: true, allBusy: false };
}

export function noteDeepaiRelay(accountId: string, now = Date.now()) {
  if (accountId) lastRelayAt.set(accountId, now);
}

export function buildDeepaiHeaders(
  account: DeepaiAccount | undefined,
  opts: {
    lane?: string;
    extra?: Record<string, string>;
    affinity?: string;
    proof?: string;
    includeCheckIn?: boolean;
    contentType?: string;
  } = {},
): Record<string, string> {
  const headers: Record<string, string> = {
    'content-type': opts.contentType || 'application/json',
    'x-deepai-code-theos': (opts.lane || deepaiLane()).trim(),
    'x-deepai-code-instance': PROCESS_INSTANCE,
    'user-agent': 'node',
    'accept': '*/*',
    'accept-language': '*',
    'sec-fetch-mode': 'cors',
  };
  const fp = machineFingerprintFor(account);
  if (fp) headers['x-deepai-code-machine'] = fp;
  if (account?.apiKey) headers['api-key'] = account.apiKey;
  if (opts.affinity) headers['x-session-affinity'] = opts.affinity;
  if (opts.proof) headers['x-deepai-code-proof'] = opts.proof;
  if (opts.includeCheckIn && account) {
    const ttlSec = account.checkInSeconds && account.checkInSeconds > 0 ? account.checkInSeconds : 600;
    if (account.checkInNonce && CHECKIN_NONCE_RE.test(account.checkInNonce)) {
      headers['x-deepai-code-check-in'] = account.checkInNonce;
    }
    const relayed = lastRelayAt.get(account.id) || 0;
    const pi = relayed > 0 && (Date.now() - relayed) < ttlSec * 1000 ? 1 : 0;
    const up = Math.max(0, Math.floor((Date.now() - PROCESS_STARTED_AT) / 1000));
    headers['x-deepai-code-beacon'] = `v=${DEEPAI_APP_VERSION};up=${up};pi=${pi}`;
  }
  if (opts.extra) {
    for (const [k, v] of Object.entries(opts.extra)) {
      if (v) headers[k] = v;
    }
  }
  return headers;
}

function deepaiTransportSender(url: string, init: RequestInit) {
  const headers = Object.fromEntries(new Headers(init.headers));
  const method = (init.method || 'GET').toUpperCase();
  let pathname = '';
  try { pathname = new URL(url).pathname; } catch { return undefined; }
  if (method === 'POST' && (pathname.endsWith('/deepai_code/chat/completions') || pathname.endsWith('/deepai_code/responses'))) {
    return typeof init.body === 'string' ? nativeSender(url, undefined, init.body, { kind: 'deepai', headers }) : undefined;
  }
  let op: DeepaiOperation | undefined;
  if (method === 'GET' && pathname.endsWith('/deepai_code/models')) op = 'models';
  else if (method === 'GET' && pathname.endsWith('/deepai_code/theos')) op = 'theos';
  else if (method === 'GET' && pathname.endsWith('/get_usage_summary')) op = 'usageSummary';
  else if (method === 'POST' && (pathname.endsWith('/desktop_auth/exchange/') || pathname.endsWith('/desktop_auth/exchange/v2/'))) op = 'authExchange';
  else if (method === 'POST' && pathname.endsWith('/deepai_code/web_search')) op = 'webSearch';
  else if (method === 'POST' && pathname.endsWith('/deepai_code/find_service')) op = 'findService';
  else if (method === 'POST' && pathname.endsWith('/speech_to_text')) op = 'speechToText';
  if (!op) return undefined;
  if (op === 'speechToText') {
    const raw = init.body instanceof Uint8Array ? Buffer.from(init.body) : typeof init.body === 'string' ? Buffer.from(init.body) : undefined;
    return raw ? deepaiSender(url, op, headers, { bodyBase64: raw.toString('base64') }) : undefined;
  }
  if (method === 'POST') {
    const body = typeof init.body === 'string'
      ? init.body
      : init.body instanceof Uint8Array
        ? Buffer.from(init.body).toString('utf8')
        : undefined;
    return body ? deepaiSender(url, op, headers, { body }) : undefined;
  }
  return deepaiSender(url, op, headers);
}

/**
 * Performs an upstream fetch that never follows HTTP redirects (3xx -> normalized 401 auth_required JSON).
 */
export async function deepaiFetch(
  url: string,
  init: RequestInit,
  routeId?: string,
): Promise<Response> {
  const send = deepaiTransportSender(url, init);
  const res = await networkFetch(url, { ...init, redirect: 'manual' }, deepaiRouteId(routeId), send);
  if (res.status >= 300 && res.status < 400) {
    await res.body?.cancel().catch(() => {});
    return new Response(
      JSON.stringify({
        error: {
          type: 'auth_required',
          code: 'auth_required',
          message: `upstream redirected the request to the login page (API key invalid or expired, status=${res.status})`,
        },
      }),
      { status: 401, headers: { 'content-type': 'application/json' } },
    );
  }
  return res;
}

export function captureCheckInFromPayload(account: DeepaiAccount, payload: any, sentNonce?: string, now = Date.now()): boolean {
  let changed = false;
  if (sentNonce && CHECKIN_NONCE_RE.test(sentNonce)) {
    account.ackedNonce = sentNonce;
    account.ackedAt = now;
    changed = true;
  }
  const ci = payload?.check_in;
  if (ci && typeof ci === 'object' && typeof ci.nonce === 'string' && CHECKIN_NONCE_RE.test(ci.nonce) && Number(ci.seconds) > 0) {
    account.checkInNonce = ci.nonce;
    account.checkInSeconds = Math.floor(Number(ci.seconds));
    account.checkInAt = now;
    changed = true;
  }
  return changed;
}

export function checkInDue(account: DeepaiAccount | undefined, now = Date.now()): boolean {
  if (!account) return false;
  if (account.checkInLockedUntil && now < account.checkInLockedUntil) return false;
  if (account.checkInNonce && CHECKIN_NONCE_RE.test(account.checkInNonce) && account.ackedAt && account.ackedAt > 0) {
    const ttlMs = (account.checkInSeconds && account.checkInSeconds > 0 ? account.checkInSeconds : 600) * 1000;
    if ((now - account.ackedAt) < ttlMs / 2) return false;
  }
  if (account.checkInAt && (now - account.checkInAt) < CHECKIN_MIN_GAP_MS) {
    return false;
  }
  return true;
}

export function applyCheckInSuccess(account: DeepaiAccount, data: any, now = Date.now()): DeepaiAllowance {
  const numBalance = data?.balance !== undefined && data?.balance !== '' && Number.isFinite(Number(data.balance))
    ? Number(data.balance)
    : undefined;
  const allowance: DeepaiAllowance = {
    enabled: data?.enabled !== false,
    ...(data?.balance !== undefined ? { balance: String(data.balance) } : {}),
    ...(data?.granted !== undefined ? { granted: String(data.granted) } : {}),
    ...(numBalance !== undefined ? { remaining: numBalance } : {}),
    ...(typeof data?.refresh_at === 'string' && data.refresh_at ? { refreshAt: data.refresh_at } : {}),
    ...(Number(data?.lane_version) > 0 ? { laneVersion: Number(data.lane_version) } : {}),
    ...(data?.check_in?.nonce ? { checkInNonce: String(data.check_in.nonce) } : {}),
    ...(Number(data?.check_in?.seconds) > 0 ? { checkInSeconds: Math.floor(Number(data.check_in.seconds)) } : {}),
    ...(typeof data?.is_pro === 'boolean' ? { pro: data.is_pro } : {}),
    checkedAt: now,
  };
  account.theos = allowance;
  if (typeof data?.is_pro === 'boolean') account.isPro = data.is_pro;
  account.status = 'ok';
  account.failures = 0;
  account.lastError = '';
  account.probeFailures = 0;
  account.probeAfter = 0;
  if (numBalance !== undefined && numBalance > 0) {
    account.quotaUntil = 0;
  } else if (numBalance === undefined && allowance.enabled) {
    account.quotaUntil = 0;
  }
  if (Number(data?.lane_version) > Number(deepaiLane() || 0)) {
    deepaiState().detectedLane = String(Number(data.lane_version));
  }
  return allowance;
}

export async function probeAccountTheos(
  account: DeepaiAccount,
  opts: { routeId?: string; signal?: AbortSignal; strict?: boolean; timeoutMs?: number; retriedLane?: boolean } = {},
): Promise<{ ok: boolean; allowance?: DeepaiAllowance; error?: string; code?: string; status?: number }> {
  const now = Date.now();
  const s = deepaiState();
  const beforeLane = deepaiLane();
  const sentNonce = account.checkInNonce && CHECKIN_NONCE_RE.test(account.checkInNonce) ? account.checkInNonce : '';
  const proof = await proofCheckIn(s.proofMode, s.proofHelper, {
    nonce: sentNonce,
    apiKey: account.apiKey,
    machineFP: machineFingerprintFor(account),
    instance: PROCESS_INSTANCE,
    version: DEEPAI_APP_VERSION,
  });
  const headers = buildDeepaiHeaders(account, {
    includeCheckIn: true,
    ...(proof ? { proof } : {}),
  });
  const baseSig = cancellable(opts.timeoutMs ?? 20_000);
  const timeoutSignal = opts.signal ? AbortSignal.any([baseSig, opts.signal]) : baseSig;
  account.checkInAt = now;

  let res: Response;
  try {
    res = await deepaiFetch(deepaiModelUrl('/theos'), { method: 'GET', headers, signal: timeoutSignal }, opts.routeId);
  } catch (e: any) {
    const msg = redactError(e?.message || String(e), 240);
    recordProbeFailure(account, msg, !!opts.strict);
    persist();
    return { ok: false, error: msg };
  }

  const rawText = await res.text().catch(() => '');
  let parsed: any = null;
  try { parsed = JSON.parse(rawText); } catch { /* ignore */ }

  if (parsed && typeof parsed === 'object') {
    captureCheckInFromPayload(account, parsed, res.ok || parsed.check_in ? sentNonce : undefined, Date.now());
  } else if (res.ok && sentNonce) {
    account.ackedNonce = sentNonce;
    account.ackedAt = Date.now();
  }

  if (res.ok) {
    const allowance = applyCheckInSuccess(account, parsed || {}, Date.now());
    persist();
    return { ok: true, allowance, status: res.status };
  }

  const errInfo = parseDeepaiErrorResponse(res.status, rawText, res.headers.get('content-type') || '');
  if ((res.status === 426 || errInfo.code === 'lane_version_unsupported') && !opts.retriedLane) {
    const detected = await detectLane(account, opts.routeId, timeoutSignal);
    if (detected.lane && detected.lane !== beforeLane) {
      return probeAccountTheos(account, { ...opts, retriedLane: true });
    }
  }
  if (errInfo.code === 'social_login_required') {
    account.status = 'blocked';
    account.lastError = errInfo.message;
    account.lastErrAt = Date.now();
    persist();
    return { ok: false, error: errInfo.message, code: errInfo.code, status: res.status };
  }
  if (errInfo.code === 'check_in_refused') {
    account.checkInLockedUntil = Date.now() + CHECKIN_REFUSED_LOCK_MS;
    account.probeAfter = Math.max(account.probeAfter || 0, account.checkInLockedUntil);
    persist();
    return { ok: false, error: errInfo.message, code: errInfo.code, status: res.status };
  }
  if (!opts.strict) {
    recordProbeFailure(account, errInfo.message, false);
  } else {
    recordProbeFailure(account, errInfo.message, true);
  }
  persist();
  return { ok: false, error: errInfo.message, code: errInfo.code, status: res.status };
}

function recordProbeFailure(account: DeepaiAccount, message: string, markAccountError: boolean) {
  const n = (account.probeFailures || 0) + 1;
  account.probeFailures = n;
  // Exponential backoff 2m -> 4m -> 8m -> 16m -> 30m max so failing accounts don't storm /theos.
  const backoffMs = Math.min(30 * 60_000, (1 << Math.min(n - 1, 4)) * 2 * 60_000);
  account.probeAfter = Date.now() + backoffMs;
  if (markAccountError) {
    account.status = 'error';
    account.lastError = message;
    account.lastErrAt = Date.now();
    account.failures = (account.failures || 0) + 1;
  }
}

export async function ensureCheckIn(
  account: DeepaiAccount,
  opts: { routeId?: string; signal?: AbortSignal; budgetMs?: number } = {},
): Promise<boolean> {
  if (opts.signal?.aborted) return false;
  if (!checkInDue(account)) return true;
  let job = inFlightChecks.get(account.id);
  if (!job) {
    const budget = opts.budgetMs ?? deepaiState().checkInBudgetMs ?? CHECKIN_ATTEMPT_BUDGET_MS;
    if (budget <= 0) return false;
    job = (async () => {
      try {
        const r = await probeAccountTheos(account, {
          routeId: opts.routeId,
          strict: false,
          timeoutMs: budget,
        });
        return r.ok;
      } catch {
        return false;
      }
    })().finally(() => {
      inFlightChecks.delete(account.id);
    });
    inFlightChecks.set(account.id, job);
  }
  const sig = opts.signal;
  if (!sig) return job;
  return new Promise<boolean>(resolve => {
    let settled = false;
    const finish = (v: boolean) => {
      if (settled) return;
      settled = true;
      sig.removeEventListener('abort', onAbort);
      resolve(v);
    };
    const onAbort = () => finish(false);
    sig.addEventListener('abort', onAbort, { once: true });
    job!.then(finish, () => finish(false));
  });
}

export function laneCandidates(currentLane = deepaiLane()): string[] {
  const base = Number.parseInt(currentLane, 10);
  if (!Number.isFinite(base) || base <= 0) return [DEEPAI_DEFAULT_LANE];
  const out: string[] = [];
  for (let lane = base; lane <= base + 6; lane++) out.push(String(lane));
  for (let lane = base - 1; lane >= 2; lane--) out.push(String(lane));
  return out;
}

export async function detectLane(
  account: DeepaiAccount,
  routeId?: string,
  signal?: AbortSignal,
): Promise<{ lane?: string; error?: string }> {
  const s = deepaiState();
  const current = deepaiLane();
  let lastError = 'All candidate lanes were rejected (426)';
  for (const candidate of laneCandidates(current)) {
    if (signal?.aborted) return { error: 'Cancelled' };
    try {
      const headers = buildDeepaiHeaders(account, { lane: candidate });
      const res = await deepaiFetch(deepaiModelUrl('/models'), {
        method: 'GET',
        headers,
        signal: signal ? AbortSignal.any([cancellable(10_000), signal]) : cancellable(10_000),
      }, routeId);
      await res.body?.cancel().catch(() => {});
      if (res.ok) {
        if (candidate !== current) {
          s.detectedLane = candidate;
          if (s.lane && s.lane.trim() === current) s.lane = '';
          persist();
        }
        return { lane: candidate };
      }
      lastError = `Lane ${candidate} rejected (HTTP ${res.status})`;
    } catch (e: any) {
      lastError = redactError(e?.message || String(e), 200);
    }
  }
  return { error: lastError };
}

export function needsQuotaRefresh(a: DeepaiAccount, now = Date.now(), staleAfterMs = GUARD_STALE_MS): boolean {
  if (!a.enabled || a.status === 'blocked') return false;
  if (a.probeAfter && a.probeAfter > now) return false;
  if (!a.theos || !a.theos.checkedAt) return true;
  const rt = parseRefreshAt(a.theos.refreshAt);
  if (rt > 0 && now >= rt) return true;
  if (staleAfterMs > 0 && (now - a.theos.checkedAt) >= staleAfterMs) return true;
  return false;
}

function quotaDueRank(a: DeepaiAccount, now = Date.now()): number {
  const rt = parseRefreshAt(a.theos?.refreshAt);
  if (rt > 0 && now >= rt) return 0;
  if (!a.theos?.checkedAt) return 1;
  return 2;
}

export function sortByDue(accts: DeepaiAccount[], now = Date.now()): DeepaiAccount[] {
  return [...accts].sort((a, b) => {
    const ra = quotaDueRank(a, now);
    const rb = quotaDueRank(b, now);
    if (ra !== rb) return ra - rb;
    return (a.theos?.checkedAt || 0) - (b.theos?.checkedAt || 0);
  });
}

export async function warmCheckIns(limit = 4, signal?: AbortSignal): Promise<number> {
  const now = Date.now();
  const candidates: DeepaiAccount[] = [];
  for (const a of deepaiAccounts()) {
    if (!a.enabled || a.status === 'blocked') continue;
    const cool = warmCooldown.get(a.id);
    if (cool && now < cool.until) continue;
    if (!checkInDue(a, now)) continue;
    candidates.push(a);
    if (candidates.length >= limit) break;
  }
  if (!candidates.length) return 0;
  let ran = 0;
  const workers = Math.min(2, candidates.length);
  let cursor = 0;
  await Promise.all(Array.from({ length: workers }, async () => {
    while (cursor < candidates.length && !signal?.aborted) {
      const acct = candidates[cursor++];
      ran++;
      const ok = await ensureCheckIn(acct, { signal, budgetMs: WARM_CHECKIN_BUDGET_MS });
      const ts = Date.now();
      if (ok) {
        warmCooldown.delete(acct.id);
      } else {
        const cur = warmCooldown.get(acct.id)?.fails || 0;
        const fails = cur + 1;
        const waitMs = Math.min(20 * 60_000, (1 << Math.min(fails - 1, 4)) * 2 * 60_000);
        warmCooldown.set(acct.id, { fails, until: ts + waitMs });
      }
    }
  }));
  return ran;
}

export async function reprobeStaleAccounts(limit = GUARD_BATCH, signal?: AbortSignal): Promise<number> {
  const now = Date.now();
  const due = sortByDue(deepaiAccounts().filter(a => needsQuotaRefresh(a, now, GUARD_STALE_MS)), now);
  const picked = limit > 0 ? due.slice(0, limit) : due;
  if (!picked.length) return 0;
  let probed = 0;
  let cursor = 0;
  await Promise.all(Array.from({ length: Math.min(4, picked.length) }, async () => {
    while (cursor < picked.length && !signal?.aborted) {
      const a = picked[cursor++];
      if (probingAccounts.has(a.id)) continue;
      probingAccounts.add(a.id);
      try {
        probed++;
        await probeAccountTheos(a, { strict: false, signal, timeoutMs: 20_000 });
      } finally {
        probingAccounts.delete(a.id);
      }
    }
  }));
  return probed;
}

export function startDeepaiMaintenance(): () => void {
  if (process.env.NODE_ENV === 'test' || process.env.POLYGATE_TEST_MODE === '1') {
    return () => {};
  }
  const ac = new AbortController();
  const active = () => !!deepaiProvider()?.enabled && deepaiAccounts().some(a => a.enabled);
  const warmTimer = setInterval(() => {
    if (active()) void warmCheckIns(4, ac.signal).catch(() => {});
  }, 60_000);
  const guardTimer = setInterval(() => {
    if (active()) void reprobeStaleAccounts(GUARD_BATCH, ac.signal).catch(() => {});
  }, GUARD_INTERVAL_MS);
  warmTimer.unref?.();
  guardTimer.unref?.();
  return () => {
    ac.abort();
    clearInterval(warmTimer);
    clearInterval(guardTimer);
  };
}

export function publicDeepaiAccount(a: DeepaiAccount, now = Date.now()) {
  const fp = machineFingerprintFor(a);
  return {
    id: a.id,
    name: a.name,
    keyHint: maskApiKeyHint(a.apiKey),
    isPro: !!a.isPro,
    enabled: !!a.enabled,
    group: a.group || 'default',
    addedAt: a.addedAt,
    lastUsed: a.lastUsed || 0,
    status: a.status || 'unknown',
    ready: accountReady(a, now),
    degraded: accountDegraded(a, now),
    inFlight: inFlightCount(a.id),
    lastError: a.lastError || '',
    lastErrAt: a.lastErrAt || 0,
    failures: a.failures || 0,
    quotaUntil: a.quotaUntil || 0,
    machineId: a.machineId || '',
    machineFp: fp ? fp.slice(0, 12) : '',
    theos: a.theos,
    checkInAt: a.checkInAt || 0,
    ackedAt: a.ackedAt || 0,
    checkInLockedUntil: a.checkInLockedUntil || 0,
    source: a.source || 'manual',
  };
}

export function publicDeepaiSettings() {
  const s = deepaiState();
  return {
    origin: deepaiOrigin(),
    lane: s.lane || '',
    detectedLane: s.detectedLane || '',
    effectiveLane: deepaiLane(),
    checkInBudgetMs: s.checkInBudgetMs ?? CHECKIN_ATTEMPT_BUDGET_MS,
    maxRetries: s.maxRetries ?? 2,
    maxInFlightPerAccount: s.maxInFlightPerAccount ?? 0,
    contextBodyBytes: s.contextBodyBytes ?? 196608,
    bodyCapMode: s.bodyCapMode || 'warn',
    presetDesktopShape: !!s.presetDesktopShape,
    proofMode: s.proofMode || 'off',
    proofHelper: s.proofHelper || '',
    requestTimeoutMs: s.requestTimeoutMs ?? 120000,
  };
}

export function availabilityMatrix(now = Date.now()) {
  const accts = deepaiAccounts();
  let enabled = 0;
  let ready = 0;
  let degraded = 0;
  let blocked = 0;
  let quotaExhausted = 0;
  let totalTheos = 0;
  let availableTheos = 0;
  let totalGranted = 0;
  let knownTheosAccounts = 0;
  let withTheosAccounts = 0;
  let nextRefreshAt = 0;
  let inFlightTotal = 0;

  for (const a of accts) {
    inFlightTotal += inFlightCount(a.id);
    if (a.enabled) enabled++;
    if (a.status === 'blocked') blocked++;
    else if (a.quotaUntil && a.quotaUntil > now) quotaExhausted++;
    else if (accountReady(a, now)) ready++;
    if (accountDegraded(a, now)) degraded++;
    const bal = parseBalanceValue(a);
    if (bal !== undefined) {
      knownTheosAccounts++;
      if (bal > 0) {
        withTheosAccounts++;
        totalTheos += bal;
        if (a.enabled && a.status !== 'blocked' && !(a.quotaUntil && a.quotaUntil > now)) {
          availableTheos += bal;
        }
      }
    }
    const granted = a.theos?.granted !== undefined && a.theos.granted !== '' ? Number(String(a.theos.granted).trim()) : NaN;
    if (Number.isFinite(granted) && granted > 0) totalGranted += granted;
    const rt = parseRefreshAt(a.theos?.refreshAt);
    if (rt > now && (!nextRefreshAt || rt < nextRefreshAt)) nextRefreshAt = rt;
  }

  return {
    total: accts.length,
    enabled,
    ready,
    degraded,
    blocked,
    quotaExhausted,
    totalTheos: Math.round(totalTheos * 100) / 100,
    availableTheos: Math.round(availableTheos * 100) / 100,
    totalGranted: Math.round(totalGranted * 100) / 100,
    knownTheosAccounts,
    withTheosAccounts,
    nextRefreshAt,
    inFlightTotal,
    lane: deepaiLane(),
  };
}

export function resetDeepaiRuntime() {
  rrCursor = 0;
  inFlight.clear();
  lastRelayAt.clear();
  stickyAffinity.clear();
  inFlightChecks.clear();
  probingAccounts.clear();
  warmCooldown.clear();
  catalogMeta.clear();
}
