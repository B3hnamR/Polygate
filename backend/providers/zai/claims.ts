import { createHash, randomBytes, randomUUID } from 'node:crypto';
import { GatewayError } from '../../queue';
import { logEvent } from '../../logbook';
import { notify } from '../../notifications';
import { persist, redactError, settings, zaiClaimsPolicy, ZAI_BASE, ZAI_ID } from '../../state';
import {
  clampPollIntervalMsPolicy,
  isCampaignPlanNamePolicy,
  isStartPlanIdPolicy,
  parseDailyTimePolicy,
  weekendWindowPolicy,
} from './claims-policy';
import { networkFetch, routeAfter, routeForProvider } from '../../transport';
import { proxyFetch, selectedFetch } from '../../routing/selected-fetch';
import { zaiSender, type ZaiOperation } from '../native-transport';
import type { ZaiAccount, ZaiClaimSchedule } from '../../types';
import { captchaPool, fetchCaptchaConfig, sidecarMint, type CaptchaTicket } from './captcha';
import {
  APP_VERSION,
  clearQuotaCap,
  clientHeaders,
  isAccountSuspended,
  isPlanActive,
  label,
  parseBalance,
  zaiAccounts,
  zaiBaseUrl,
  zaiClientVersion,
  zaiState,
} from './pool';
import { jwtClaims } from './auth';
import { generatorState, persistRotatedGeneratedRow, settleGeneratedClaim, unclaimedGeneratedAccounts } from './generator';
import { pickZaiClaimProxy } from './proxies';
import { AsyncLocalStorage } from 'node:async_hooks';
import { parseSocksUrl, socksBridge } from '../../socks-bridge';

const CLI_CLIENT_ID = 'client_P8X5CMWmlaRO9gyO-KSqtg';
const CHAT_AUTHORIZE_URL = 'https://chat.z.ai/api/oauth/authorize';
const CAMPAIGN_NAMES = new Set(['ZCODE GLOBAL BUILD', 'ZCODE WEEKEND BUILD']);

const WEEKEND_START_DAY = 6; // Saturday (UTC/getUTCDay: 0=Sun .. 6=Sat)
const WEEKEND_LENGTH_MS = 2 * 86_400_000;
const DEFAULT_DAILY_TIME = '19:02';
const DEFAULT_UTC_OFFSET = 8.0;

export type ClaimOffer = {
  planId: string;
  name: string;
  source: 'billing' | 'marketing';
  campaignId?: string;
};

export type ClaimResult = {
  accountId: string;
  email: string;
  ok: boolean;
  claimed: boolean;
  alreadyClaimed: boolean;
  needsCaptcha: boolean;
  unavailable?: boolean;
  routeProblem: boolean;
  plans: string[];
  granted: string[];
  offers: ClaimOffer[];
  route?: string;
  code?: number;
  error?: string;
};

export type ClaimBatchStatus = {
  running: boolean;
  stopRequested: boolean;
  total: number;
  done: number;
  succeeded: number;
  alreadyClaimed: number;
  failed: number;
  needsCaptcha: number;
  startedAt: number;
  finishedAt: number;
  currentEmail: string;
  lastError: string;
  batchError: string;
  results: ClaimResult[];
};

export type WeekendWindowInfo = {
  active: boolean;
  startsAt: number;
  endsAt: number;
  nextStartsAt: number;
  utcOffsetHours: number;
};

export type ClaimOptions = {
  planId?: string;
  dryRun?: boolean;
  forceDirect?: boolean;
  signal?: AbortSignal;
  routeId?: string;
  dailyOnly?: boolean;
  mintCaptcha?: () => Promise<CaptchaTicket | null>;
  cachedZcodeJwt?: string;
};

export function abortableSleep(ms: number, signal?: AbortSignal): Promise<void> {
  return new Promise<void>((resolve, reject) => {
    if (signal?.aborted) return reject(signal.reason);
    const t = setTimeout(resolve, ms);
    signal?.addEventListener('abort', () => { clearTimeout(t); reject(signal.reason); }, { once: true });
  });
}
const sleep = abortableSleep;
const claimRoute = new AsyncLocalStorage<{ proxy: string }>();

function claimFetch(
  url: string,
  init: RequestInit & { polygateQuiet?: boolean },
  route: string,
  op?: ZaiOperation,
): Promise<Response> {
  const selected = claimRoute.getStore();
  const body = typeof init.body === 'string' ? init.body : undefined;
  const sender = op ? zaiSender(url, op, (init.headers || {}) as Record<string, string>, body) : undefined;
  if (!selected) {
    return networkFetch(url, init, route, sender);
  }
  const { polygateQuiet, ...request } = init;
  return selected.proxy
    ? proxyFetch(url, request, sender, selected.proxy)
    : selectedFetch(url, { ...request, proxy: '' } as RequestInit, sender);
}

export function isStartPlanId(planId: string, includeCampaign = false): boolean {
  return isStartPlanIdPolicy(planId, includeCampaign, zaiClaimsPolicy);
}

export function isCampaignPlanName(name: string): boolean {
  return isCampaignPlanNamePolicy(name, zaiClaimsPolicy);
}

export function parseDailyTime(raw?: string): { hour: number; minute: number; formatted: string } {
  return parseDailyTimePolicy(raw, zaiClaimsPolicy);
}

export function weekendWindow(nowMs = Date.now(), utcOffsetHours = DEFAULT_UTC_OFFSET): WeekendWindowInfo {
  return weekendWindowPolicy(nowMs, utcOffsetHours, zaiClaimsPolicy);
}

function perAccountDeviceMid(account: ZaiAccount): string {
  if (account.deviceMid) return account.deviceMid;
  const hash = createHash('sha256').update('zcode-device:' + (account.email || account.id || account.token)).digest('hex');
  return `${hash.slice(0, 8)}-${hash.slice(8, 12)}-5${hash.slice(13, 16)}-a${hash.slice(17, 20)}-${hash.slice(20, 32)}`;
}

function claimPlatform(): string {
  return `${process.platform === 'win32' ? 'win32' : process.platform}-x64`;
}

function rootZaiApi(): string {
  return (zaiBaseUrl() || ZAI_BASE).replace(/\/$/, '');
}

export async function exchangeChatForZcodeJwt(account: ZaiAccount, routeId: string, proxyUrl?: string, signal?: AbortSignal): Promise<string> {
  const base = rootZaiApi();
  const ver = zaiClientVersion() || APP_VERSION;
  const mid = perAccountDeviceMid(account);
  const request = (url: string, init: RequestInit & { polygateQuiet?: boolean }, route: string, op?: ZaiOperation) => {
    signal?.throwIfAborted();
    if (signal) init = { ...init, signal: AbortSignal.any([signal, ...(init.signal ? [init.signal] : [])]) };
    if (proxyUrl === undefined) return claimFetch(url, init, route, op);
    const { polygateQuiet, ...requestInit } = init;
    const body = typeof requestInit.body === 'string' ? requestInit.body : undefined;
    const sender = op ? zaiSender(url, op, (requestInit.headers || {}) as Record<string, string>, body) : undefined;
    return proxyUrl
      ? proxyFetch(url, requestInit, sender, proxyUrl)
      : selectedFetch(url, requestInit, sender);
  };
  let pollToken = randomBytes(32).toString('hex');

  const initHeaders = clientHeaders(pollToken, mid, false);
  const initResp = await request(
    `${base}/oauth/cli/init`,
    {
      method: 'POST',
      headers: initHeaders,
      body: JSON.stringify({ provider: 'zai' }),
      signal: AbortSignal.timeout(25_000),
      polygateQuiet: true,
    },
    routeId,
    'oauthCliInit'
  );
  const initJson: any = await initResp.json().catch(() => undefined);
  if (!initResp.ok || initJson?.code !== 0 || !initJson?.data?.flow_id) {
    throw new GatewayError(initJson?.msg || `OAuth CLI init failed (HTTP ${initResp.status})`, initResp.status === 401 ? 401 : 502);
  }
  const flowId = String(initJson.data.flow_id);
  pollToken = String(initJson.data.poll_token || pollToken);
  const authorizeUrl = String(initJson.data.authorize_url || '');
  const stateMatch = /[?&]state=([^&]+)/.exec(authorizeUrl);
  const state = stateMatch ? decodeURIComponent(stateMatch[1]) : '';
  // device_auth.py:55 clamps both ends: a malformed or changed poll_interval_sec
  // must not park the batch on one account for minutes.
  const intervalMs = clampPollIntervalMsPolicy(initJson.data.poll_interval_sec, zaiClaimsPolicy);
  const query = new URL(authorizeUrl || 'https://chat.z.ai').searchParams;
  const redirectUri = query.get('redirect_uri') || `${base.replace(/\/api\/v1$/, '')}/app/oauth/login?redirect=${encodeURIComponent('zcode://oauth/callback')}&app_version=${encodeURIComponent(ver)}`;

  const authBody = new URLSearchParams({
    client_id: query.get('client_id') || CLI_CLIENT_ID,
    redirect_uri: redirectUri,
    state,
    response_type: query.get('response_type') || 'code',
    action: 'approve',
  });
  const inPool = zaiAccounts().includes(account);
  let webToken = account.chatToken || account.token;
  const authorize = () => request(
    CHAT_AUTHORIZE_URL,
    {
      method: 'POST',
      headers: {
        authorization: `Bearer ${webToken}`,
        'content-type': 'application/x-www-form-urlencoded',
        'x-region': 'overseas',
        origin: 'https://chat.z.ai',
        'x-webui-csrf': '1',
        'user-agent': 'Mozilla/5.0',
      },
      body: authBody.toString(),
      signal: AbortSignal.timeout(25_000),
      polygateQuiet: true,
    },
    routeId,
    'chatOauthAuthorize'
  );
  let authResp = await authorize();
  let authJson: any = await authResp.json().catch(() => undefined);
  let codeMatch = /code=(code-[0-9a-fA-F]+)/.exec(String(authJson?.redirect_url || ''));
  if (!codeMatch && account.refreshCookie) {
    const credentials = webToken;
    const grant = account.refreshCookie;
    const refreshed = await request('https://chat.z.ai/api/v1/auths/refresh', {
      method: 'POST', headers: {
        authorization: `Bearer ${credentials}`, cookie: `__Secure-owui_refresh=${grant}`,
        'x-webui-csrf': '1', 'content-type': 'application/json', origin: 'https://chat.z.ai',
        'user-agent': 'Mozilla/5.0',
      }, body: '{}', signal: AbortSignal.timeout(30_000), polygateQuiet: true,
    }, routeId, 'chatAuthRefresh');
    const fresh: any = await refreshed.json().catch(() => undefined);
    if (refreshed.ok && typeof fresh?.data?.token === 'string' && fresh.data.token.split('.').length === 3
      && (account.chatToken || account.token) === credentials && account.refreshCookie === grant) {
      const claims = jwtClaims(fresh.data.token);
      if (claims.email && String(claims.email).toLowerCase() !== account.email.toLowerCase()) throw new GatewayError('Renewed web session belongs to another account', 502);
      webToken = fresh.data.token;
      const cookie = refreshed.headers.getSetCookie().find(c => c.startsWith('__Secure-owui_refresh='));
      if (cookie) account.refreshCookie = cookie.split(';', 1)[0].slice('__Secure-owui_refresh='.length);
      account.chatToken = fresh.data.token;
      if (inPool) persist();
      else account.token = fresh.data.token;
      authResp = await authorize();
      authJson = await authResp.json().catch(() => undefined);
      codeMatch = /code=(code-[0-9a-fA-F]+)/.exec(String(authJson?.redirect_url || ''));
    }
  }
  if (!authResp.ok || !codeMatch) {
    throw new GatewayError(
      authJson?.msg || `OAuth consent failed (HTTP ${authResp.status}) — account may require ZCode desktop login`,
      authResp.status === 401 || authResp.status === 403 ? 401 : 502
    );
  }

  const cbResp = await request(
    `${base}/oauth/cli/callback/zai?code=${encodeURIComponent(codeMatch[1])}&state=${encodeURIComponent(state)}`,
    { headers: initHeaders, signal: AbortSignal.timeout(25_000), polygateQuiet: true },
    routeId,
    'oauthCliCallback'
  );
  await cbResp.body?.cancel().catch(() => {});

  for (let i = 0; i < 15; i++) {
    const pollResp = await request(
      `${base}/oauth/cli/poll/${encodeURIComponent(flowId)}`,
      { headers: clientHeaders(pollToken, mid, false), signal: AbortSignal.timeout(20_000), polygateQuiet: true },
      routeId,
      'oauthCliPoll'
    );
    const pollJson: any = await pollResp.json().catch(() => undefined);
    const data = pollJson?.data;
    if (data?.status === 'ready' && typeof data.token === 'string' && data.token) {
      return data.token;
    }
    if (data?.status === 'expired' || data?.status === 'denied' || data?.status === 'cancelled') {
      throw new GatewayError(`OAuth CLI flow ${data.status}`, 400);
    }
    if (i < 14) await sleep(intervalMs, signal);
  }
  throw new GatewayError('OAuth CLI poll timed out waiting for ZCode token', 504);
}

async function resolveZcodeJwtForClaim(account: ZaiAccount, routeId: string, cached?: string, signal?: AbortSignal): Promise<string> {
  signal?.throwIfAborted();
  if (cached) return cached;
  if (/^workos:/i.test(account.token)) return account.token;
  // Direct ZCode JWTs (whose issuer/client matches ZCode CLI/WorkOS or whose balance succeeds directly) work immediately;
  // chat.z.ai tokens are exchanged via the CLI OAuth flow when needed.
  const base = rootZaiApi();
  const ver = zaiClientVersion() || APP_VERSION;
  const mid = perAccountDeviceMid(account);
  try {
    const claims = jwtClaims(account.token);
    if (claims.iss && /zcode|workos/i.test(String(claims.iss))) return account.token;
    const probe = await claimFetch(
      `${base}/zcode-plan/billing/balance?app_version=${encodeURIComponent(ver)}`,
      { headers: clientHeaders(account.token, mid, true), signal: claimSignal(15_000, signal), polygateQuiet: true },
      routeId,
      'balance'
    );
    const env: any = await probe.json().catch(() => undefined);
    if (probe.ok && env?.code === 0 && env.data) return account.token;
  } catch {
    // Try chat->zcode OAuth exchange below.
  }
  return await exchangeChatForZcodeJwt(account, routeId, undefined, signal);
}

function claimSignal(timeout: number, signal?: AbortSignal): AbortSignal {
  return signal ? AbortSignal.any([signal, AbortSignal.timeout(timeout)]) : AbortSignal.timeout(timeout);
}

async function reportAppActivity(zcodeJwt: string, mid: string, routeId: string, signal?: AbortSignal): Promise<void> {
  const base = rootZaiApi();
  const ver = zaiClientVersion() || APP_VERSION;
  let userId = '';
  try {
    const c = jwtClaims(zcodeJwt);
    userId = String(c.user_id || c.sub || '');
  } catch {}
  const headers = clientHeaders(zcodeJwt, mid, true);
  const template = {
    client_timezone: 'UTC',
    client_language: 'en-US',
    event_text: '',
    user_id: userId,
    screen_resolution: '1920x1080',
    app_version: ver,
    device_os_category: process.platform === 'win32' ? 'windows' : 'linux',
    device_os_version: process.platform === 'win32' ? 'Windows 11 Pro' : 'Linux',
    device_mid: mid,
    mac_id: '',
    marketing_params: '{"utm_source":"z.ai"}',
  };
  for (const elementName of ['app_launch', 'app_daily_active']) {
    try {
      const r = await claimFetch(
        `${base}/event/report`,
        {
          method: 'POST',
          headers,
          body: JSON.stringify({
            ...template,
            event_id: randomUUID(),
            element_name: elementName,
            event_region: 'app',
            event_type: 'view',
            event_extra_detail: {},
          }),
          signal: claimSignal(15_000, signal),
          polygateQuiet: true,
        },
        routeId,
        'eventReport'
      );
      await r.body?.cancel().catch(() => {});
    } catch {
      // Telemetry failure is best-effort.
    }
  }
}

function walkPlanIds(node: unknown, out: ClaimOffer[], seen: Set<string>): void {
  if (!node || typeof node !== 'object') return;
  if (Array.isArray(node)) {
    for (const item of node) walkPlanIds(item, out, seen);
    return;
  }
  const obj = node as Record<string, unknown>;
  const pid = obj.plan_id ?? obj.planId;
  if (typeof pid === 'string' && pid.startsWith('zcode-') && !seen.has(pid)) {
    seen.add(pid);
    out.push({
      planId: pid,
      name: String(obj.name || obj.show_name || pid),
      source: 'billing',
    });
  }
  for (const value of Object.values(obj)) walkPlanIds(value, out, seen);
}

async function fetchBillingPreview(zcodeJwt: string, mid: string, routeId: string, signal?: AbortSignal): Promise<ClaimOffer[]> {
  const base = rootZaiApi();
  const ver = zaiClientVersion() || APP_VERSION;
  const r = await claimFetch(
    `${base}/zcode-plan/billing/preview?app_version=${encodeURIComponent(ver)}&platform=${encodeURIComponent(claimPlatform())}`,
    { headers: clientHeaders(zcodeJwt, mid, true), signal: claimSignal(20_000, signal), polygateQuiet: true },
    routeId,
    'billingPreview'
  );
  if (!r.ok) {
    await r.body?.cancel().catch(() => {});
    const routeProblem = r.status === 403 || r.status === 405 || r.status === 408 || r.status === 429 || r.status >= 500;
    throw Object.assign(new GatewayError(`Billing preview HTTP ${r.status}`, r.status), { routeProblem });
  }
  const j: any = await r.json().catch(() => undefined);
  if (!j || typeof j !== 'object' || typeof j.code !== 'number') {
    throw new GatewayError('Malformed billing preview response', 502);
  }
  if (j.code !== 0 && j.code !== 200) {
    const routeProblem = j.code === 3012 || j.code === 405 || j.code === -1;
    throw Object.assign(new GatewayError(`Billing preview failed (code=${j.code})`, 502), { code: j.code, routeProblem });
  }
  if (j.data === null || j.data === undefined) return [];
  if (typeof j.data !== 'object') throw new GatewayError('Malformed billing preview data', 502);
  const found: ClaimOffer[] = [];
  walkPlanIds(j, found, new Set());
  return found;
}

async function fetchMarketingPlans(zcodeJwt: string, mid: string, routeId: string, signal?: AbortSignal): Promise<ClaimOffer[]> {
  const base = rootZaiApi();
  const r = await claimFetch(
    `${base}/marketing/touch?seq=0`,
    { headers: clientHeaders(zcodeJwt, mid, true), signal: claimSignal(20_000, signal), polygateQuiet: true },
    routeId,
    'marketingTouch'
  );
  if (!r.ok) {
    await r.body?.cancel().catch(() => {});
    const routeProblem = r.status === 403 || r.status === 405 || r.status === 408 || r.status === 429 || r.status >= 500;
    throw Object.assign(new GatewayError(`Marketing feed HTTP ${r.status}`, r.status), { routeProblem });
  }
  const j: any = await r.json().catch(() => undefined);
  if (!j || typeof j !== 'object' || typeof j.code !== 'number') {
    throw new GatewayError('Malformed marketing response', 502);
  }
  if (j.code !== 0 && j.code !== 200) {
    const routeProblem = j.code === 3012 || j.code === 405 || j.code === -1;
    throw Object.assign(new GatewayError(`Marketing feed failed (code=${j.code})`, 502), { code: j.code, routeProblem });
  }
  if (!Array.isArray(j.data?.deliveries)) throw new GatewayError('Marketing response has no deliveries', 502);
  const deliveries = j.data.deliveries;
  const offers: ClaimOffer[] = [];
  const seen = new Set<string>();
  for (const delivery of deliveries) {
    if (!delivery || typeof delivery !== 'object') continue;
    const campaignId = String(delivery.campaign_id || '');
    for (const slot of ['banner', 'popup'] as const) {
      const content = delivery[slot];
      if (!content || typeof content !== 'object') continue;
      const buttons = Array.isArray(content.buttons) ? content.buttons : [];
      for (const button of buttons) {
        const action = button?.action;
        if (action?.type !== 'claim_zcode_plan') continue;
        const pid = String(action?.args?.plan_id || '').trim();
        if (!pid || seen.has(pid)) continue;
        seen.add(pid);
        let name = pid;
        for (const k of ['background', 'hero'] as const) {
          const zplan = content?.[k]?.args?.zcode_plan;
          if (zplan && zplan.plan_id === pid && zplan.name) {
            name = String(zplan.name);
            break;
          }
        }
        offers.push({ planId: pid, name, source: 'marketing', ...(campaignId ? { campaignId } : {}) });
      }
    }
  }
  return offers;
}

async function fetchClaimBalance(zcodeJwt: string, mid: string, routeId: string, signal?: AbortSignal) {
  const base = rootZaiApi();
  const ver = zaiClientVersion() || APP_VERSION;
  const r = await claimFetch(
    `${base}/zcode-plan/billing/balance?app_version=${encodeURIComponent(ver)}`,
    { headers: clientHeaders(zcodeJwt, mid, true), signal: claimSignal(20_000, signal), polygateQuiet: true },
    routeId,
    'balance'
  );
  if (!r.ok) {
    await r.body?.cancel().catch(() => {});
    throw Object.assign(new GatewayError(`Balance HTTP ${r.status}`, r.status), { routeProblem: true });
  }
  const j: any = await r.json().catch(() => undefined);
  if (!j || j.code !== 0 || !j.data || typeof j.data !== 'object') {
    throw Object.assign(new GatewayError(`Balance business failure (code=${j?.code ?? -1})`, 502), {
      code: typeof j?.code === 'number' ? j.code : -1,
      routeProblem: j?.code === 3012 || j?.code === 405 || j?.code === -1,
    });
  }
  const parsed = parseBalance(j.data);
  const activeIds = (Array.isArray(j.data.plans) ? j.data.plans : [])
    .filter((p: any) => p?.status === 'active' && typeof p.plan_id === 'string').map((p: any) => p.plan_id as string);
  const entitlements = (Array.isArray(j.data.plans) ? j.data.plans : []).flatMap((p: any) =>
    Array.isArray(p?.entitlements) ? p.entitlements.map((e: any) => e?.plan_id || p.plan_id).filter((id: unknown) => typeof id === 'string') : []);
  return { ...parsed, activeIds: activeIds as string[], entitledIds: [...new Set<string>([...activeIds, ...entitlements])] };
}

async function postClaimPlan(
  zcodeJwt: string,
  mid: string,
  planId: string,
  routeId: string,
  ticket?: CaptchaTicket | null,
  signal?: AbortSignal
): Promise<{ code: number; msg: string }> {
  const base = rootZaiApi();
  const headers = clientHeaders(zcodeJwt, mid, true);
  headers['x-platform'] = claimPlatform();
  headers.accept = '*/*';
  if (ticket?.param) {
    headers['x-aliyun-captcha-verify-param'] = ticket.param;
    if (ticket.region) headers['x-aliyun-captcha-verify-region'] = ticket.region;
  }
  try {
    const r = await claimFetch(
      `${base}/zcode-plan/billing/claim`,
      {
        method: 'POST',
        headers,
        body: JSON.stringify({ plan_id: planId }),
        signal: claimSignal(25_000, signal),
        polygateQuiet: true,
      },
      routeId,
      'billingClaim'
    );
    if (!r.ok) {
      await r.body?.cancel().catch(() => {});
      return { code: -1, msg: `claim HTTP ${r.status}` };
    }
    const j: any = await r.json().catch(() => undefined);
    if (!j || typeof j.code !== 'number') return { code: -1, msg: 'malformed claim envelope' };
    return { code: j.code, msg: String(j.msg || '') };
  } catch (e: any) {
    return { code: -1, msg: redactError(String(e?.message || e)) };
  }
}

function isRouteCode(code: number | undefined, msg: string): boolean {
  if (code === -1 || code === 405 || code === 3012) return true;
  const low = msg.toLowerCase();
  return low.includes('waf') || low.includes('blocked') || low.includes('rate') || low.includes('timeout');
}

function updateAccountAfterClaim(account: ZaiAccount, parsed: ReturnType<typeof parseBalance>): void {
  const now = Date.now();
  account.plans = parsed.plans;
  account.quotas = parsed.quotas;
  account.checkedAt = now;
  account.quotaCheckError = undefined;
  account.hasPlan = !!parsed.plans.length && isPlanActive(account, now);
  account.planCheckedAt = now;
  if (account.hasPlan && !isAccountSuspended(account)) {
    if (account.problem && /Plan lost|No active plan|^Exhausted:/i.test(account.problem)) {
      delete account.problem;
    }
    if (account.deathReason === 'plan_lost') delete account.deathReason;
  }
  for (const [model, q] of Object.entries(parsed.quotas)) {
    if (q.remaining > 0 && (q.startsAt || 0) <= now) clearQuotaCap(account, model);
  }
  persist();
}

export async function claimStartForAccount(
  accountOrId: ZaiAccount | string,
  opts: ClaimOptions = {}
): Promise<ClaimResult> {
  opts.signal?.throwIfAborted();
  const account = typeof accountOrId === 'string'
    ? zaiAccounts().find(a => a.id === accountOrId || a.email === accountOrId)
    : accountOrId;
  if (!account) throw new GatewayError('Z.ai account not found', 404);

  const zaiProvider = settings.providers.find(p => p.id === ZAI_ID);
  const triedRoutes: string[] = [];
  const pickRoute = (): { id: string; name: string } => {
    if (opts.routeId) return { id: opts.routeId, name: opts.routeId };
    if (opts.forceDirect) return { id: 'direct', name: 'Direct' };
    if (!zaiProvider) return { id: 'direct', name: 'Direct' };
    if (!triedRoutes.length) {
      const first = routeForProvider(zaiProvider, '');
      triedRoutes.push(first.id);
      return { id: first.id, name: first.name };
    }
    const prev = settings.routes.find(r => r.id === triedRoutes[triedRoutes.length - 1]);
    const next = prev ? routeAfter(zaiProvider, prev, triedRoutes) : undefined;
    if (next) {
      triedRoutes.push(next.id);
      return { id: next.id, name: next.name };
    }
    return { id: triedRoutes[0], name: triedRoutes[0] };
  };

  let route = pickRoute();
  const selectedProxy = claimRoute.getStore();
  if (selectedProxy) route = { id: 'direct', name: selectedProxy.proxy ? 'Verified proxy' : 'Direct' };
  const mid = perAccountDeviceMid(account);
  let zcodeJwt = '';
  try {
    zcodeJwt = await resolveZcodeJwtForClaim(account, route.id, opts.cachedZcodeJwt, opts.signal);
  } catch (e: any) {
    return {
      accountId: account.id,
      email: label(account),
      ok: false,
      claimed: false,
      alreadyClaimed: false,
      needsCaptcha: false,
      routeProblem: e?.status !== 401,
      plans: (account.plans || []).map(p => p.name).filter(Boolean),
      granted: [],
      offers: [],
      route: route.name,
      error: redactError(String(e?.message || e)),
    };
  }

  let initialBalance: Awaited<ReturnType<typeof fetchClaimBalance>> | undefined;
  try {
    initialBalance = await fetchClaimBalance(zcodeJwt, mid, route.id, opts.signal);
    updateAccountAfterClaim(account, initialBalance);
  } catch (e: any) {
    // Continue and attempt activity/preview on next route if needed.
  }

  const initialNames = initialBalance?.activeIds || [];
  const entitledIds = new Set<string>(initialBalance?.entitledIds || []);
  const alreadyStarter = initialNames.some(id => isStartPlanId(id));

  opts.signal?.throwIfAborted();
  await reportAppActivity(zcodeJwt, mid, route.id, opts.signal);

  const offers: ClaimOffer[] = [];
  const seenOffers = new Set<string>();
  const errors: any[] = [];
  if (!alreadyStarter) {
    try {
      for (const o of await fetchBillingPreview(zcodeJwt, mid, route.id, opts.signal)) {
        if (!seenOffers.has(o.planId)) {
          seenOffers.add(o.planId);
          offers.push(o);
        }
      }
    } catch (e) {
      errors.push(e);
    }
  }
  try {
    for (const o of await fetchMarketingPlans(zcodeJwt, mid, route.id, opts.signal)) {
      if (!seenOffers.has(o.planId)) {
        seenOffers.add(o.planId);
        offers.push(o);
      }
    }
  } catch (e) {
    errors.push(e);
  }

  opts.signal?.throwIfAborted();
  let candidates = opts.dailyOnly ? offers.filter(o => isCampaignPlanName(o.name)) : offers.slice();
  if (opts.planId && !candidates.some(c => c.planId === opts.planId)) {
    candidates.unshift({ planId: opts.planId, name: opts.planId, source: 'billing' });
  }
  candidates = candidates.filter(c => c.planId === opts.planId || !entitledIds.has(c.planId));

  if (!offers.length && errors.length && !candidates.length) {
    const firstErr = errors[0];
    return {
      accountId: account.id,
      email: label(account),
      ok: alreadyStarter,
      claimed: alreadyStarter,
      alreadyClaimed: alreadyStarter,
      needsCaptcha: false,
      routeProblem: firstErr?.routeProblem ?? true,
      plans: [...entitledIds],
      granted: [],
      offers,
      route: route.name,
      code: firstErr?.code,
      error: redactError(String(firstErr?.message || firstErr)),
    };
  }

  if (opts.dryRun || !candidates.length) {
    return {
      accountId: account.id,
      email: label(account),
      ok: alreadyStarter,
      claimed: alreadyStarter,
      alreadyClaimed: alreadyStarter,
      needsCaptcha: false,
      routeProblem: false,
      plans: [...entitledIds],
      granted: [],
      offers,
      route: route.name,
      ...(candidates.length ? {} : { error: alreadyStarter ? '' : 'No claimable plan in billing preview or marketing feed' }),
    };
  }

  const mint = opts.mintCaptcha || (async () => {
    const cfg = await fetchCaptchaConfig(
      route.id,
      (selectedProxy?.proxy || opts.signal)
        ? (u, init) => {
            const sig = opts.signal && init?.signal
              ? AbortSignal.any([opts.signal, init.signal])
              : (opts.signal || init?.signal);
            return claimFetch(u, { ...init, ...(sig ? { signal: sig } : {}) }, route.id);
          }
        : undefined
    ).catch(() => undefined);
    return await captchaPool.takeOrMint({
      ...(cfg ? { scene: cfg.scene, region: cfg.region, prefix: cfg.prefix } : {}),
      routeId: route.id,
      ...(selectedProxy?.proxy ? { proxyUrl: selectedProxy.proxy } : {}),
    });
  });

  const granted: string[] = [];
  const terminalCodes: number[] = [];
  let needsCaptcha = false;
  let lastCode = -1;
  let lastMsg = '';
  let routeError: { code: number; msg: string } | undefined;

  for (const candidate of candidates) {
    if (needsCaptcha) break;
    for (let attempt = 0; attempt < 2; attempt++) {
      opts.signal?.throwIfAborted();
      const ticket = await mint();
      opts.signal?.throwIfAborted();
      const resp = await postClaimPlan(zcodeJwt, mid, candidate.planId, route.id, ticket, opts.signal);
      opts.signal?.throwIfAborted();
      lastCode = resp.code;
      lastMsg = `${candidate.planId}: ${resp.code} ${resp.msg}`.trim();
      if (isRouteCode(resp.code, resp.msg)) {
        routeError = { code: resp.code, msg: lastMsg };
      }
      if (resp.code === 0 || resp.code === 1003 || resp.msg.toLowerCase().includes('already')) {
        granted.push(candidate.planId);
        break;
      }
      if (resp.code === 3007) {
        needsCaptcha = true;
        break;
      }
      if (resp.code === 1001 || resp.code === 1005) {
        break;
      }
      if (attempt === 0) await sleep(2000, opts.signal);
    }
    terminalCodes.push(lastCode);
  }

  let finalBalance: Awaited<ReturnType<typeof fetchClaimBalance>> | undefined;
  let balanceError: any;
  try {
    finalBalance = await fetchClaimBalance(zcodeJwt, mid, route.id, opts.signal);
    updateAccountAfterClaim(account, finalBalance);
  } catch (e) {
    balanceError = e;
  }

  const mergedPlanNames = finalBalance?.activeIds || [];
  opts.signal?.throwIfAborted();
  const activeStarter = mergedPlanNames.some(id => isStartPlanId(id));
  const activeCampaign = mergedPlanNames.some(id => ['zcode-v3-start-plan-1024', 'zcode-v3-start-plan-500m'].includes(id));
  const claimed = activeStarter || activeCampaign || (granted.length > 0 && !!finalBalance?.entitledIds.some(id => isStartPlanId(id, true)));
  const unavailable = !balanceError && !routeError && terminalCodes.length === candidates.length && terminalCodes.length > 0 && terminalCodes.every(c => c === 1005);

  const error = claimed
    ? undefined
    : needsCaptcha
      ? 'The claim endpoint asked for an Aliyun captcha ticket (3007) — ensure captcha-mint or Chromium fallback is available.'
      : unavailable
        ? 'Server answered 1005 (quota/limit reached) for every offered plan.'
         : balanceError?.message || (lastCode === 1003 ? 'Already claimed, but not present in balance/entitlements yet; re-check after effective_at' : lastMsg || 'Claim did not land');

  return {
    accountId: account.id,
    email: label(account),
    ok: claimed,
    claimed,
    alreadyClaimed: activeStarter && granted.length === 0,
    needsCaptcha,
    ...(unavailable ? { unavailable: true } : {}),
    routeProblem: !claimed && !needsCaptcha && !unavailable && (Boolean(routeError) || isRouteCode(lastCode, lastMsg)),
    plans: mergedPlanNames,
    granted,
    offers,
    route: route.name,
    ...(!claimed ? { code: routeError?.code ?? lastCode, error } : {}),
  };
}

let batchState: ClaimBatchStatus = {
  running: false,
  stopRequested: false,
  total: 0,
  done: 0,
  succeeded: 0,
  alreadyClaimed: 0,
  failed: 0,
  needsCaptcha: 0,
  startedAt: 0,
  finishedAt: 0,
  currentEmail: '',
  lastError: '',
  batchError: '',
  results: [],
};
let batchPromise: Promise<ClaimBatchStatus> | null = null;
let batchAbort: AbortController | undefined;

export function claimBatchStatus(): ClaimBatchStatus {
  return { ...batchState, results: batchState.results.slice() };
}

export function stopClaimBatch(): { ok: boolean; running: boolean } {
  if (!batchState.running) return { ok: true, running: false };
  batchState.stopRequested = true;
  batchAbort?.abort();
  return { ok: true, running: true };
}

export function startClaimAll(opts: ClaimOptions & { includeAlreadyClaimed?: boolean; delayMs?: number } = {}): Promise<ClaimBatchStatus> {
  if (batchState.running && batchPromise) return batchPromise;

  const pending = unclaimedGeneratedAccounts();
  const accounts = [...pending, ...(opts.includeAlreadyClaimed ? zaiAccounts().filter(a => a.enabled !== false
    && !pending.some(p => p.email === a.email)) : [])];
  batchAbort = new AbortController();
  batchState = {
    running: true,
    stopRequested: false,
    total: accounts.length,
    done: 0,
    succeeded: 0,
    alreadyClaimed: 0,
    failed: 0,
    needsCaptcha: 0,
    startedAt: Date.now(),
    finishedAt: 0,
    currentEmail: '',
    lastError: '',
    batchError: '',
    results: [],
  };

  logEvent('info', 'zai-claims', `Batch claim started for ${accounts.length} account(s)`);
  batchPromise = (async () => {
    try {
      for (let i = 0; i < accounts.length; i++) {
        if (batchState.stopRequested) break;
        const acc = accounts[i];
        batchState.currentEmail = label(acc);
        try {
          const signal = claimSignal(600_000, batchAbort?.signal);
          let proxy = '';
          if (opts.forceDirect === false) {
            try { proxy = await pickZaiClaimProxy(generatorState().options?.pinnedProxy, signal); }
            catch { signal.throwIfAborted(); }
          }
          const socks = parseSocksUrl(proxy);
          if (socks) proxy = await socksBridge(socks);
          signal.throwIfAborted();
          const isPending = pending.includes(acc);
          const before = { token: acc.token, refreshCookie: acc.refreshCookie };
          let res: ClaimResult;
          try {
            res = await claimRoute.run({ proxy }, () => claimStartForAccount(acc, { ...opts, forceDirect: !proxy, signal }));
          } finally {
            if (isPending && (acc.token !== before.token || acc.refreshCookie !== before.refreshCookie)) {
              persistRotatedGeneratedRow(acc.email, before, { token: acc.token, refreshCookie: acc.refreshCookie });
            }
          }
          if (res.claimed && isPending && !opts.dryRun) {
            // api_dash.py _claim_settle: a claim that lands but fails to join
            // the pool is not a success. The ledger row keeps it recoverable,
            // so report it instead of counting a claim the pool never got.
            const settled = await settleGeneratedClaim(acc.email, signal, { token: acc.token, refreshCookie: acc.refreshCookie });
            if (batchState.stopRequested && settled.category === 'stopped') break;
            if (settled.category !== 'qualified' && settled.category !== 'duplicate') {
              res.ok = false;
              res.claimed = false;
              res.alreadyClaimed = false;
              res.error = `Claim landed but pool registration failed (${settled.category})`;
              logEvent('warn', 'zai-claims', `${label(acc)}: ${res.error}`);
            }
          } else if (batchState.stopRequested) break;
          batchState.results.push(res);
          batchState.done++;
          if (res.alreadyClaimed) batchState.alreadyClaimed++;
          else if (res.claimed) batchState.succeeded++;
          else {
            batchState.failed++;
            if (res.needsCaptcha) batchState.needsCaptcha++;
            if (res.error) batchState.lastError = res.error;
          }
        } catch (e: any) {
          if (batchState.stopRequested) break;
          const msg = redactError(String(e?.message || e));
          batchState.done++;
          batchState.failed++;
          batchState.lastError = msg;
          batchState.results.push({
            accountId: acc.id,
            email: label(acc),
            ok: false,
            claimed: false,
            alreadyClaimed: false,
            needsCaptcha: false,
            routeProblem: true,
            plans: (acc.plans || []).map(p => p.name).filter(Boolean),
            granted: [],
            offers: [],
            error: msg,
          });
        }
        if (i < accounts.length - 1 && !batchState.stopRequested) {
          await sleep(Math.max(0, opts.delayMs ?? 400), batchAbort?.signal);
        }
      }
      logEvent(
        batchState.failed > 0 && batchState.succeeded === 0 ? 'warn' : 'info',
        'zai-claims',
        `Batch claim finished: ${batchState.succeeded} claimed, ${batchState.alreadyClaimed} already held, ${batchState.failed} failed`
      );
      if (batchState.succeeded > 0) {
        notify('Z.ai batch claim completed', `${batchState.succeeded} account(s) received new plans.`, 'success');
      }
    } catch (e: any) {
      // generator.py start_claim_all: only a failure of the batch itself is a
      // batch error; per-account failures stay in lastError for display.
      if (!batchState.stopRequested) {
        batchState.batchError = redactError(String(e?.message || e)) || 'Batch failed; inspect gateway logs';
        logEvent('error', 'zai-claims', `Batch claim failed: ${batchState.batchError}`);
      }
    } finally {
      batchState.running = false;
      batchState.finishedAt = Date.now();
      batchState.currentEmail = '';
      batchPromise = null;
      batchAbort = undefined;
    }
    return claimBatchStatus();
  })();

  return batchPromise;
}

const DEFAULT_RETRY_MS = 300_000;
const SCHEDULER_POLL_MS = 30_000;
let schedulerTimer: ReturnType<typeof setInterval> | undefined;
let schedulerAttemptAt = 0;

export function claimScheduleConfig(): ZaiClaimSchedule {
  const z = zaiState();
  if (!z.claimSchedule) {
    z.claimSchedule = { enabled: false, dailyTime: DEFAULT_DAILY_TIME, utcOffsetHours: DEFAULT_UTC_OFFSET };
  }
  return z.claimSchedule;
}

export function localDateParts(nowMs: number, utcOffsetHours: number) {
  const shifted = new Date(nowMs + utcOffsetHours * 3_600_000);
  const year = shifted.getUTCFullYear();
  const month = String(shifted.getUTCMonth() + 1).padStart(2, '0');
  const day = String(shifted.getUTCDate()).padStart(2, '0');
  return {
    date: `${year}-${month}-${day}`,
    hour: shifted.getUTCHours(),
    minute: shifted.getUTCMinutes(),
  };
}

export async function tickClaimScheduler(nowMs = Date.now(), force = false): Promise<boolean> {
  const cfg = claimScheduleConfig();
  if (!force && !cfg.enabled) return false;
  if (batchState.running) return false;

  const { hour, minute, formatted } = parseDailyTime(cfg.dailyTime);
  cfg.dailyTime = formatted;
  const offset = typeof cfg.utcOffsetHours === 'number' && Number.isFinite(cfg.utcOffsetHours) ? cfg.utcOffsetHours : DEFAULT_UTC_OFFSET;
  const local = localDateParts(nowMs, offset);

  if (!force) {
    if (cfg.lastRunDate === local.date) return false;
    if (local.hour < hour || (local.hour === hour && local.minute < minute)) return false;
    if (schedulerAttemptAt > 0 && nowMs - schedulerAttemptAt < DEFAULT_RETRY_MS) return false;
  }

  schedulerAttemptAt = nowMs;
  try {
    const res = await startClaimAll({ forceDirect: cfg.mode !== 'proxy' });
    if (res.batchError) {
      // Only a batch-level refusal ("claim-all already running", the batch
      // itself threw) leaves the day pending so the next retry window tries
      // again (claim_schedule.py:142-148). A single account that fails its
      // claim must not requeue the whole batch for the rest of the day.
      cfg.lastError = res.batchError;
      persist();
      return false;
    }
    cfg.lastRunDate = local.date;
    cfg.lastRunAt = nowMs;
    cfg.lastError = res.lastError || '';
    persist();
    return true;
  } catch (e: any) {
    cfg.lastError = redactError(String(e?.message || e));
    persist();
    return false;
  }
}

export function startClaimScheduler(): void {
  if (schedulerTimer) return;
  schedulerTimer = setInterval(() => {
    void tickClaimScheduler();
  }, SCHEDULER_POLL_MS);
  schedulerTimer.unref?.();
}

export function stopClaimScheduler(): void {
  if (schedulerTimer) {
    clearInterval(schedulerTimer);
    schedulerTimer = undefined;
  }
}
