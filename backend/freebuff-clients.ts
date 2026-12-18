/**
 * Freebuff Web Cookie & Bearer PAT clients (CLI v0.2.39 admission, continuity,
 * compact heartbeats, gzip request bodies, SSE gzip recovery header, Ed25519 signing,
 * Freebucks/subscription/streak/cloud-turns parsing, and ad policy refresh).
 */
import crypto from 'node:crypto';
import { gzipSync } from 'node:zlib';
import { cancellable } from './cancel';
import { GatewayError } from './queue';
import { persist, redactError } from './state';
import { networkFetch } from './transport';
import {
  freebuffAccounts,
  freebuffRouteId,
  freebuffState,
  gravityContextForCookie,
  instanceIdForCookie,
  registerFreebuffAccountRemovedHook,
} from './freebuff-pool';
import {
  FREEBUFF_CATALOG_FETCH_HEADER,
  FREEBUFF_CATALOG_PROTOCOL_HEADER,
  FREEBUFF_CATALOG_PROTOCOL_VERSION,
  FREEBUFF_CATALOG_STALE_ERROR,
  freebuffCatalogManager,
  isCatalogStaleError,
} from './freebuff-catalog';
import {
  clientEnvironmentHeader,
  FREEBUFF_CLIENT_ENV_HEADER,
  freebucksTimeZoneHeaders,
  freebuffCheckCloudTurns,
  freebuffFetchAdsPolicy,
  freebuffGetMe,
  freebuffGetStreak,
} from './freebuff-extras';
import { DEFAULT_CLI_VERSION } from './freebuff-models';
import {
  freebuffDeviceSigner,
  isFreebuffDeviceKeyUnknownError,
} from './freebuff-signing';
import type { FreebuffAccount, FreebuffFreebucksSnapshot, FreebuffSubscriptionSnapshot } from './types';

export const WEB_HOST = 'https://freebuff.com';
export const CODEBUFF_API_BASE = 'https://www.codebuff.com';
export const DESKTOP_UA =
  'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/151.0.0.0 Safari/537.36';
export const CODEBUFF_HEADER_UA =
  'ai-sdk/openai-compatible/0.0.0-test/codebuff ai-sdk/provider-utils/3.0.25 runtime/browser';
export const DESKTOP_BELOW_CHAT = 'Desktop-Below-Chat';

export const FREEBUFF_SESSION_PATH = '/api/v1/freebuff/session';
export const FREEBUFF_SESSION_ADMISSION_PATH = '/api/v1/freebuff/session/admission';
export const FREEBUFF_SESSION_REUSE_PATH = '/api/v1/freebuff/session/reuse';
export const FREEBUFF_SESSION_ATTEMPT_PATH = '/api/v1/freebuff/session/attempt';

export const FREEBUFF_INSTANCE_HEADER = 'x-freebuff-instance-id';
export const FREEBUFF_REUSE_INSTANCE_HEADER = 'x-freebuff-reuse-instance-id';
export const FREEBUFF_MODEL_HEADER = 'x-freebuff-model';
export const FREEBUFF_WALLET_SPEND_LIMIT_HEADER = 'x-freebuff-wallet-spend-limit';
export const FREEBUFF_INCLUDE_UNUSED_RATE_LIMITS_HEADER = 'x-freebuff-include-unused-rate-limits';
export const FREEBUFF_COMPACT_SESSION_HEADER = 'x-freebuff-compact-session';
export const FREEBUFF_MULTI_SESSION_HEADER = 'x-freebuff-multi-session';
export const FREEBUFF_HEARTBEAT_HEADER = 'x-freebuff-heartbeat';
export const FREEBUFF_TAKEOVER_INSTANCE_HEADER = 'x-freebuff-takeover-instance-id';
export const FREEBUFF_SESSION_RENEWAL_HEADER = 'x-freebuff-session-renewal-id';
export const FREEBUFF_PURCHASE_CONTINUITY_HEADER = 'x-freebuff-purchase-continuity';
export const FREEBUFF_CLIENT_VERSION_HEADER = 'x-freebuff-client-version';
export const FREEBUFF_ACTING_USER_HEADER = 'x-freebuff-acting-user-id';
export const FREEBUFF_DESKTOP_ATTEMPT_HEADER = 'x-freebuff-desktop-attempt-id';
export const FREEBUFF_SSE_GZIP_RECOVERY_HEADER = 'x-freebuff-sse-gzip-recovery';

export const FREEBUFF_CLI_CLAIM_PREFIX = 'cli:';
export const SESSION_POLL_INTERVAL_SEC = 5;
export const SESSION_HEARTBEAT_INTERVAL_SEC = 45;

const MIN_GZIP_REQUEST_BODY_BYTES = 1024;
const GZIP_REFUSED_COOLDOWN_MS = 10 * 60_000;
let gzipRefusedUntil = 0;

export function resetGzipRefusalForTests() {
  gzipRefusedUntil = 0;
}

export function newFreebuffCliInstanceId(): string {
  return `${FREEBUFF_CLI_CLAIM_PREFIX}${crypto.randomUUID()}`;
}

export function freebuffCliAttemptId(instanceId?: string): string | undefined {
  return instanceId?.startsWith(FREEBUFF_CLI_CLAIM_PREFIX)
    ? instanceId.slice(FREEBUFF_CLI_CLAIM_PREFIX.length)
    : undefined;
}

export type FreeSessionGateCode =
  | 'session_expired'
  | 'waiting_room_required'
  | 'session_superseded'
  | null;

export function classifyFreeSessionGate(statusCode?: number, errorCode?: string | null): FreeSessionGateCode {
  if (errorCode === 'session_expired' && (statusCode === undefined || statusCode === 410)) {
    return 'session_expired';
  }
  if (errorCode === 'waiting_room_required' && (statusCode === undefined || statusCode === 428)) {
    return 'waiting_room_required';
  }
  if (errorCode === 'session_superseded' && (statusCode === undefined || statusCode === 409)) {
    return 'session_superseded';
  }
  return null;
}

export function mergeCompactActiveSession<T extends Record<string, any>>(
  current: T | null | undefined,
  next: T,
): T | null {
  if (!current || current.status !== 'active' || next.status !== 'active') return null;
  const curId = current.instanceId ?? current.instance_id;
  const nextId = next.instanceId ?? next.instance_id;
  if (curId !== nextId || current.model !== next.model) return null;
  return {
    ...next,
    rateLimit: next.rateLimit ?? current.rateLimit,
    rateLimitsByModel: next.rateLimitsByModel ?? next.rate_limits_by_model ?? current.rateLimitsByModel ?? current.rate_limits_by_model,
    subscription: next.subscription ?? current.subscription,
    freebucks: next.freebucks !== undefined ? next.freebucks : current.freebucks,
  };
}

export function webHostOf(): string {
  return (freebuffState().webHost || WEB_HOST).trim().replace(/\/+$/, '');
}

export function codebuffBaseOf(): string {
  const raw = (freebuffState().baseUrl || CODEBUFF_API_BASE).trim().replace(/\/+$/, '');
  return raw === 'https://codebuff.com' ? 'https://www.codebuff.com' : raw;
}

export function cliVersionOf(): string {
  return (freebuffState().cliVersion || DEFAULT_CLI_VERSION).trim() || DEFAULT_CLI_VERSION;
}

export function webHeaders(cookie: string, json: boolean): Record<string, string> {
  const h: Record<string, string> = {
    cookie,
    origin: WEB_HOST,
    referer: `${WEB_HOST}/chat`,
    accept: '*/*',
    'user-agent': DESKTOP_UA,
    'x-freebuff-instance-id': instanceIdForCookie(cookie),
  };
  if (json) h['content-type'] = 'application/json';
  return h;
}

export function bearerHeaders(token: string, extra?: Record<string, string>): Record<string, string> {
  return {
    authorization: `Bearer ${token}`,
    'content-type': 'application/json',
    'user-agent': CODEBUFF_HEADER_UA,
    [FREEBUFF_CLIENT_VERSION_HEADER]: cliVersionOf(),
    ...freebucksTimeZoneHeaders(),
    [FREEBUFF_CLIENT_ENV_HEADER]: clientEnvironmentHeader(),
    ...extra,
  };
}

/** SSE block encoder converting Freebuff `/api/chat/stream` events into OpenAI chunks. */
export class WebStreamEncoder {
  private toolIndex = new Map<string, number>();
  private nextToolIndex = 0;
  hasToolCalls = false;
  lastThreadId: string | null = null;
  upstreamError: string | null = null;

  private toolSlot(rawId?: string | null): { index: number; id: string } {
    const key = rawId && rawId.length > 0 ? rawId : `anon_${this.nextToolIndex}`;
    let index = this.toolIndex.get(key);
    if (index === undefined) {
      index = this.nextToolIndex++;
      this.toolIndex.set(key, index);
    }
    return { index, id: `call_${key}` };
  }

  finishChunk(): string {
    const reason = this.hasToolCalls ? 'tool_calls' : 'stop';
    return `data: ${JSON.stringify({
      object: 'chat.completion.chunk',
      choices: [{ index: 0, delta: {}, finish_reason: reason }],
    })}\n\n`;
  }

  encodeBlock(block: string): { output: string; done: boolean } {
    const textParts: string[] = [];
    const reasoningParts: string[] = [];
    const toolParts: Array<Record<string, unknown>> = [];
    let done = false;

    for (const rawLine of block.split(/\r?\n/)) {
      const line = rawLine.trim();
      if (!line.startsWith('data:')) continue;
      const jsonStr = line.slice(5).trim();
      if (!jsonStr || jsonStr === '[DONE]') continue;
      let ev: any;
      try {
        ev = JSON.parse(jsonStr);
      } catch {
        continue;
      }
      if (!this.upstreamError && ev && ev.error !== undefined && ev.error !== null) {
        this.upstreamError = typeof ev.error === 'string' ? ev.error : JSON.stringify(ev.error);
        const errOut = `data: ${JSON.stringify({
          error: { message: this.upstreamError, type: 'upstream_error' },
        })}\n\n`;
        return { output: errOut, done: true };
      }
      const type = String(ev?.type || '');
      if (type === 'delta' && typeof ev.text === 'string') {
        textParts.push(ev.text);
      } else if (type === 'agent_delta' && typeof ev.text === 'string') {
        textParts.push(ev.text);
      } else if (type === 'reasoning_delta' && typeof ev.text === 'string') {
        reasoningParts.push(ev.text);
      } else if (type === 'agent_tool' && typeof ev.toolName === 'string' && ev.toolName) {
        const { index, id } = this.toolSlot(typeof ev.toolCallId === 'string' ? ev.toolCallId : null);
        this.hasToolCalls = true;
        toolParts.push({
          index,
          id,
          type: 'function',
          function: { name: ev.toolName, arguments: '{}' },
        });
      } else if (type === 'meta' || type === 'title') {
        const tid = ev.threadId ?? ev.thread_id;
        if (typeof tid === 'string' && tid) this.lastThreadId = tid;
      } else if (type === 'done') {
        done = true;
      }
    }

    let out = '';
    for (const r of reasoningParts) {
      out += `data: ${JSON.stringify({
        object: 'chat.completion.chunk',
        choices: [{ index: 0, delta: { reasoning_content: r }, finish_reason: null }],
      })}\n\n`;
    }
    for (const t of textParts) {
      out += `data: ${JSON.stringify({
        object: 'chat.completion.chunk',
        choices: [{ index: 0, delta: { content: t }, finish_reason: null }],
      })}\n\n`;
    }
    for (const tc of toolParts) {
      out += `data: ${JSON.stringify({
        object: 'chat.completion.chunk',
        choices: [{ index: 0, delta: { tool_calls: [tc] }, finish_reason: null }],
      })}\n\n`;
    }
    if (done) {
      out += this.finishChunk();
      out += 'data: [DONE]\n\n';
    }
    return { output: out, done };
  }
}

function findDoubleNewline(buf: Buffer): number {
  const lf = buf.indexOf('\n\n');
  const crlf = buf.indexOf('\r\n\r\n');
  if (lf >= 0 && crlf >= 0) return Math.min(lf + 2, crlf + 4);
  if (lf >= 0) return lf + 2;
  if (crlf >= 0) return crlf + 4;
  return -1;
}

async function fetchJson(
  url: string,
  init: RequestInit,
  routeId: string,
): Promise<{ status: number; data: any; raw: string; headers: Headers }> {
  const resp = await networkFetch(url, init, routeId);
  const raw = await resp.text().catch(() => '');
  let data: any = null;
  try {
    data = raw ? JSON.parse(raw) : null;
  } catch {
    data = null;
  }
  return { status: resp.status, data, raw, headers: resp.headers };
}

// ===========================================================================
// Web Cookie Protocol Endpoints
// ===========================================================================

export async function webFreebuffSession(cookie: string, routeId: string, signal?: AbortSignal) {
  const { status, data, raw } = await fetchJson(
    `${webHostOf()}/api/web/freebuff-session`,
    { method: 'GET', headers: webHeaders(cookie, false), signal: signal ?? cancellable(20_000) },
    routeId,
  );
  if (status < 200 || status >= 300 || !data) {
    throw new GatewayError(`Web freebuff-session HTTP ${status}: ${raw.slice(0, 240)}`, status >= 400 ? status : 502);
  }
  return data;
}

export async function webAuthSession(cookie: string, routeId: string, signal?: AbortSignal) {
  const { status, data, raw } = await fetchJson(
    `${webHostOf()}/api/auth/session`,
    { method: 'GET', headers: webHeaders(cookie, false), signal: signal ?? cancellable(15_000) },
    routeId,
  );
  if (status < 200 || status >= 300 || !data) {
    throw new GatewayError(`Web auth/session HTTP ${status}: ${raw.slice(0, 240)}`, status >= 400 ? status : 502);
  }
  return data;
}

export async function webUsageSummary(cookie: string, routeId: string, signal?: AbortSignal) {
  const { status, data, raw } = await fetchJson(
    `${webHostOf()}/api/web/usage-summary`,
    { method: 'GET', headers: webHeaders(cookie, false), signal: signal ?? cancellable(15_000) },
    routeId,
  );
  if (status < 200 || status >= 300) {
    throw new GatewayError(`Web usage-summary HTTP ${status}: ${raw.slice(0, 240)}`, status >= 400 ? status : 502);
  }
  return data;
}

export async function webListThreads(cookie: string, routeId: string, signal?: AbortSignal) {
  const { status, data, raw } = await fetchJson(
    `${webHostOf()}/api/chat/threads`,
    { method: 'GET', headers: webHeaders(cookie, false), signal: signal ?? cancellable(15_000) },
    routeId,
  );
  if (status < 200 || status >= 300) {
    throw new GatewayError(`Web threads HTTP ${status}: ${raw.slice(0, 240)}`, status >= 400 ? status : 502);
  }
  return data;
}

export async function webDeleteThread(cookie: string, threadId: string, routeId: string, signal?: AbortSignal): Promise<boolean> {
  const resp = await networkFetch(
    `${webHostOf()}/api/chat/threads/${encodeURIComponent(threadId)}`,
    { method: 'DELETE', headers: webHeaders(cookie, false), signal: signal ?? cancellable(15_000) },
    routeId,
  );
  await resp.body?.cancel().catch(() => {});
  if (resp.status >= 200 && resp.status < 300) return true;
  if (resp.status === 404) return false;
  throw new GatewayError(`Failed to delete Freebuff thread ${threadId}: HTTP ${resp.status}`, resp.status >= 400 ? resp.status : 502);
}

/**
 * Streams `POST /api/chat/stream` with web Cookie + GravityContext, translating SSE to OpenAI chunks.
 * Upstream currently returns `409 chat_moved`; this reports the upstream response directly without bypass.
 */
export async function webChatStream(opts: {
  cookie: string;
  model: string;
  content: string;
  threadId?: string | null;
  reasoningEffort?: string | null;
  images?: any[];
  attachments?: any[];
  webHost?: string;
  routeId: string;
  signal: AbortSignal;
}): Promise<{ response: Response; encoder: WebStreamEncoder }> {
  const base = (opts.webHost || webHostOf()).replace(/\/+$/, '');
  const payload = {
    threadId: opts.threadId ?? null,
    content: opts.content,
    model: opts.model,
    reasoningEffort: opts.reasoningEffort ?? null,
    gravity: gravityContextForCookie(opts.cookie),
    images: opts.images ?? [],
    attachments: opts.attachments ?? [],
  };
  const resp = await networkFetch(
    `${base}/api/chat/stream`,
    {
      method: 'POST',
      headers: webHeaders(opts.cookie, true),
      body: JSON.stringify(payload),
      signal: opts.signal,
    },
    opts.routeId,
  );
  if (!resp.ok) {
    const text = await resp.text().catch(() => '');
    throw new GatewayError(`Freebuff web chat HTTP ${resp.status}: ${text.slice(0, 400)}`, resp.status);
  }
  const encoder = new WebStreamEncoder();
  const reader = resp.body?.getReader();
  if (!reader) {
    return {
      encoder,
      response: new Response(`${encoder.finishChunk()}data: [DONE]\n\n`, {
        headers: { 'content-type': 'text/event-stream' },
      }),
    };
  }
  let buf = Buffer.alloc(0);
  let finished = false;
  const stream = new ReadableStream<Uint8Array>({
    async pull(controller) {
      if (finished) {
        controller.close();
        return;
      }
      while (true) {
        const { done, value } = await reader.read();
        if (done) {
          finished = true;
          let tailOut = '';
          let tailDone = false;
          if (buf.length > 0) {
            const tailEnc = encoder.encodeBlock(buf.toString('utf8'));
            tailOut += tailEnc.output;
            tailDone = tailEnc.done;
            buf = Buffer.alloc(0);
          }
          if (!tailDone && !encoder.upstreamError) {
            tailOut += `${encoder.finishChunk()}data: [DONE]\n\n`;
          }
          if (tailOut) controller.enqueue(Buffer.from(tailOut));
          controller.close();
          return;
        }
        buf = Buffer.concat([buf, Buffer.from(value)]);
        let out = '';
        let pos: number;
        while ((pos = findDoubleNewline(buf)) !== -1) {
          const block = buf.subarray(0, pos).toString('utf8');
          buf = buf.subarray(pos);
          const enc = encoder.encodeBlock(block);
          out += enc.output;
          if (enc.done) {
            finished = true;
            await reader.cancel().catch(() => {});
            break;
          }
        }
        if (out) {
          controller.enqueue(Buffer.from(out));
          if (finished) controller.close();
          return;
        }
        if (finished) {
          controller.close();
          return;
        }
      }
    },
    cancel(reason) {
      return reader.cancel(reason);
    },
  });

  return {
    encoder,
    response: new Response(stream, { headers: { 'content-type': 'text/event-stream' } }),
  };
}

// ===========================================================================
// Bearer PAT Protocol Endpoints + CLI v0.2.39 Session Admission & Signing
// ===========================================================================

function generateClientSessionId(): string {
  const alphabet = '0123456789abcdefghijklmnopqrstuvwxyz';
  const bytes = crypto.randomBytes(13);
  let out = '';
  for (let i = 0; i < 13; i++) out += alphabet[bytes[i] % alphabet.length];
  return out;
}

const NON_2XX_SESSION_STATUSES = new Set([
  'country_blocked',
  'banned',
  'model_locked',
  'model_unavailable',
  'premium_slot_taken',
  'purchase_claim_released',
  'purchase_in_use',
  'purchase_capacity',
  'rate_limited',
  'spend_limited',
  'ip_capped',
]);

async function buildSignedSessionHeaders(opts: {
  token: string;
  userId?: string;
  method: 'GET' | 'POST' | 'DELETE';
  url: string;
  routeId: string;
  body?: string;
  instanceId?: string;
  modelOrHandle?: string;
  takeoverInstanceId?: string;
  renewalId?: string;
  compact?: boolean;
  catalogFetchId?: string | null;
  useCatalog?: boolean;
}): Promise<Record<string, string>> {
  const f = freebuffState();
  const multiSession = f.multiSession !== false;
  const attemptId = freebuffCliAttemptId(opts.instanceId);
  const extra: Record<string, string> = {};

  if (multiSession || attemptId) {
    extra[FREEBUFF_MULTI_SESSION_HEADER] = '1';
    extra[FREEBUFF_PURCHASE_CONTINUITY_HEADER] = '1';
    if (attemptId && opts.method !== 'GET') {
      extra[FREEBUFF_DESKTOP_ATTEMPT_HEADER] = attemptId;
    }
    if (opts.method === 'GET' && opts.instanceId) {
      extra[FREEBUFF_HEARTBEAT_HEADER] = '1';
      if (!opts.compact) {
        extra[FREEBUFF_INCLUDE_UNUSED_RATE_LIMITS_HEADER] = '1';
      }
    }
  } else if (opts.method === 'GET') {
    extra[FREEBUFF_INCLUDE_UNUSED_RATE_LIMITS_HEADER] = '1';
  }

  if (opts.method === 'GET' && opts.compact) {
    extra[FREEBUFF_COMPACT_SESSION_HEADER] = '1';
  }
  if ((multiSession || opts.method !== 'POST') && opts.instanceId) {
    extra[FREEBUFF_INSTANCE_HEADER] = opts.instanceId;
  }
  if (opts.method === 'POST') {
    if (opts.modelOrHandle) extra[FREEBUFF_MODEL_HEADER] = opts.modelOrHandle;
    if (opts.takeoverInstanceId) extra[FREEBUFF_TAKEOVER_INSTANCE_HEADER] = opts.takeoverInstanceId;
    if (opts.renewalId) extra[FREEBUFF_SESSION_RENEWAL_HEADER] = opts.renewalId;
    extra[FREEBUFF_WALLET_SPEND_LIMIT_HEADER] = 'session';
  }
  if (opts.useCatalog) {
    extra[FREEBUFF_CATALOG_PROTOCOL_HEADER] = FREEBUFF_CATALOG_PROTOCOL_VERSION;
    if (opts.catalogFetchId) {
      extra[FREEBUFF_CATALOG_FETCH_HEADER] = opts.catalogFetchId;
    }
    if (f.deviceSigningEnabled !== false) {
      const sig = await freebuffDeviceSigner.headers(
        { token: opts.token, accountId: opts.userId, apiHost: codebuffBaseOf() },
        { method: opts.method, url: opts.url, body: opts.body, fetchId: opts.catalogFetchId },
        { register: true, routeId: opts.routeId },
      );
      Object.assign(extra, sig);
    }
  }
  return bearerHeaders(opts.token, extra);
}

export async function bearerGetSession(
  token: string,
  instanceId: string | undefined,
  routeId: string,
  signal?: AbortSignal,
  opts?: { userId?: string; compact?: boolean; catalogFetchId?: string; useCatalog?: boolean },
) {
  const url = `${codebuffBaseOf()}${FREEBUFF_SESSION_PATH}`;
  const headers = await buildSignedSessionHeaders({
    token,
    userId: opts?.userId,
    method: 'GET',
    url,
    routeId,
    instanceId,
    compact: opts?.compact,
    catalogFetchId: opts?.catalogFetchId,
    useCatalog: opts?.useCatalog,
  });
  const { status, data, raw } = await fetchJson(
    url,
    { method: 'GET', headers, signal: signal ?? cancellable(20_000) },
    routeId,
  );
  if (status === 404) return { status: 'none' };
  if (status === 403 && data && (data.status === 'country_blocked' || data.status === 'banned')) {
    return data;
  }
  if (status < 200 || status >= 300 || !data) {
    if (typeof data?.error === 'string' && isFreebuffDeviceKeyUnknownError(data.error)) {
      freebuffDeviceSigner.forgetRegistration({ token, accountId: opts?.userId, apiHost: codebuffBaseOf() });
    }
    throw new GatewayError(`Freebuff bearer session HTTP ${status}: ${raw.slice(0, 240)}`, status >= 400 ? status : 502);
  }
  return data;
}

export async function bearerAdmitSession(
  acct: Pick<FreebuffAccount, 'id' | 'token' | 'userId' | 'kind'>,
  model: string,
  instanceId: string | undefined,
  routeId: string,
  opts: {
    signal?: AbortSignal;
    takeoverInstanceId?: string;
    renewalId?: string;
    useCatalog?: boolean;
  } = {},
) {
  const base = codebuffBaseOf();
  const useCatalog = opts.useCatalog !== false && freebuffState().catalogEnabled !== false;

  const attemptAdmit = async (useLegacyEndpoint: boolean) => {
    const cat = useCatalog ? freebuffCatalogManager.get(acct.id) : null;
    const target = useCatalog && cat ? freebuffCatalogManager.resolveTarget(acct as FreebuffAccount, model) : null;
    const wireModel = target?.catalogMode ? target.wireModel : model;
    const url = `${base}${useLegacyEndpoint ? FREEBUFF_SESSION_PATH : FREEBUFF_SESSION_ADMISSION_PATH}`;
    const body = '{}';
    const headers = await buildSignedSessionHeaders({
      token: acct.token,
      userId: acct.userId,
      method: 'POST',
      url,
      routeId,
      body,
      instanceId,
      modelOrHandle: wireModel,
      takeoverInstanceId: opts.takeoverInstanceId,
      renewalId: opts.renewalId,
      catalogFetchId: target?.fetchId,
      useCatalog: !!cat,
    });
    return {
      url,
      ...(await fetchJson(
        url,
        { method: 'POST', headers, body, signal: opts.signal ?? cancellable(20_000) },
        routeId,
      )),
    };
  };

  let res = await attemptAdmit(false);
  if (res.status === 404 || res.status === 405) {
    res = await attemptAdmit(true);
  } else if (
    res.status === 409 &&
    (res.data?.error === FREEBUFF_CATALOG_STALE_ERROR || isCatalogStaleError(res.data)) &&
    useCatalog
  ) {
    const refreshed = await freebuffCatalogManager.refreshAfterStale(acct as FreebuffAccount, routeId, opts.signal);
    if (refreshed) {
      res = await attemptAdmit(false);
    }
  }

  if (res.data && typeof res.data.status === 'string' && NON_2XX_SESSION_STATUSES.has(res.data.status)) {
    return res.data;
  }
  if (res.status < 200 || res.status >= 300 || !res.data) {
    if (typeof res.data?.error === 'string' && isFreebuffDeviceKeyUnknownError(res.data.error)) {
      freebuffDeviceSigner.forgetRegistration({ token: acct.token, accountId: acct.userId, apiHost: base });
    }
    throw new GatewayError(
      `Create freebuff session HTTP ${res.status}: ${res.raw.slice(0, 240)}`,
      res.status >= 400 ? res.status : 502,
    );
  }
  return res.data;
}

/** Backwards-compatible wrapper used by existing callers/tests. */
export async function bearerCreateSession(
  token: string,
  model: string,
  instanceId: string | undefined,
  routeId: string,
  signal?: AbortSignal,
) {
  return bearerAdmitSession(
    { id: '', token, kind: 'bearer' },
    model,
    instanceId ?? newFreebuffCliInstanceId(),
    routeId,
    { signal, useCatalog: false },
  );
}

export async function bearerReuseSession(
  token: string,
  instanceId: string,
  routeId: string,
  signal?: AbortSignal,
) {
  const url = `${codebuffBaseOf()}${FREEBUFF_SESSION_REUSE_PATH}`;
  const { status, data, raw } = await fetchJson(
    url,
    {
      method: 'POST',
      headers: bearerHeaders(token, {
        [FREEBUFF_REUSE_INSTANCE_HEADER]: instanceId,
        [FREEBUFF_MULTI_SESSION_HEADER]: '1',
      }),
      body: '{}',
      signal: signal ?? cancellable(15_000),
    },
    routeId,
  );
  if (status < 200 || status >= 300 || !data) {
    throw new GatewayError(`Reuse freebuff session HTTP ${status}: ${raw.slice(0, 240)}`, status >= 400 ? status : 502);
  }
  return data;
}

export async function bearerHeartbeat(
  token: string,
  instanceId: string,
  routeId: string,
  compact: boolean = true,
) {
  const url = `${codebuffBaseOf()}${FREEBUFF_SESSION_PATH}`;
  const headers = await buildSignedSessionHeaders({
    token,
    method: 'GET',
    url,
    routeId,
    instanceId,
    compact,
  });
  const resp = await networkFetch(
    url,
    { method: 'GET', headers, signal: cancellable(15_000) },
    routeId,
  );
  await resp.body?.cancel().catch(() => {});
  return resp.ok;
}

export async function bearerDeleteSession(token: string, instanceId: string, routeId: string) {
  const attemptId = freebuffCliAttemptId(instanceId);
  const path = attemptId ? FREEBUFF_SESSION_ATTEMPT_PATH : FREEBUFF_SESSION_PATH;
  const url = `${codebuffBaseOf()}${path}`;
  const headers = await buildSignedSessionHeaders({
    token,
    method: 'DELETE',
    url,
    routeId,
    instanceId,
  });
  const resp = await networkFetch(
    url,
    { method: 'DELETE', headers, signal: cancellable(15_000) },
    routeId,
  );
  await resp.body?.cancel().catch(() => {});
  return resp.ok || resp.status === 404;
}

export async function bearerStartRun(
  token: string,
  agentId: string,
  routeId: string,
  signal?: AbortSignal,
): Promise<string> {
  const { status, data, raw } = await fetchJson(
    `${codebuffBaseOf()}/api/v1/agent-runs`,
    {
      method: 'POST',
      headers: bearerHeaders(token),
      body: JSON.stringify({ action: 'START', agentId, ancestorRunIds: [] }),
      signal: signal ?? cancellable(15_000),
    },
    routeId,
  );
  if (status < 200 || status >= 300) {
    throw new GatewayError(`Start agent-run HTTP ${status}: ${raw.slice(0, 240)}`, status >= 400 ? status : 502);
  }
  const runId = data?.run_id || data?.runId;
  if (typeof runId !== 'string' || !runId) {
    throw new GatewayError('Start agent-run response missing runId', 502);
  }
  return runId;
}

export async function bearerFinishRun(token: string, runId: string, routeId: string, totalSteps = 1) {
  const resp = await networkFetch(
    `${codebuffBaseOf()}/api/v1/agent-runs`,
    {
      method: 'POST',
      headers: bearerHeaders(token),
      body: JSON.stringify({
        action: 'FINISH',
        runId,
        status: 'completed',
        totalSteps,
        directCredits: 0,
        totalCredits: 0,
      }),
      signal: AbortSignal.timeout(10_000),
    },
    routeId,
  );
  await resp.body?.cancel().catch(() => {});
}

async function isGzipUnsupportedRefusal(resp: Response): Promise<boolean> {
  if (resp.status !== 400) return false;
  const text = await resp.clone().text().catch(() => '');
  try {
    return JSON.parse(text)?.message === 'Invalid JSON in request body';
  } catch {
    return false;
  }
}

/**
 * Forwards `POST /api/v1/chat/completions` using CLI v0.2.39 wire protocol:
 * `codebuff_metadata` (`surface: 'cli'`, `freebuff_multi_session`, optional effort),
 * Ed25519 signature over the exact plain body bytes, SSE gzip recovery header,
 * and gzip request-body compression >= 1KB (with 10-min 400 fallback cooldown).
 */
export async function bearerChatCompletions(
  token: string,
  body: Record<string, any>,
  runId: string,
  instanceId: string | undefined,
  routeId: string,
  signal: AbortSignal,
  opts?: {
    accountId?: string;
    userId?: string;
    fetchId?: string;
    reasoningEffort?: string;
    useCatalog?: boolean;
  },
): Promise<Response> {
  const f = freebuffState();
  const attemptId = freebuffCliAttemptId(instanceId);
  const metadata = {
    ...(body.codebuff_metadata && typeof body.codebuff_metadata === 'object' ? body.codebuff_metadata : {}),
    run_id: runId,
    cost_mode: 'free',
    client_id: generateClientSessionId(),
    ...(instanceId ? { freebuff_instance_id: instanceId } : {}),
    ...(attemptId || f.multiSession !== false ? { freebuff_multi_session: '1', surface: 'cli' } : {}),
    ...(opts?.reasoningEffort ? { freebuff_reasoning_effort: opts.reasoningEffort } : {}),
    freebuff_client_env: clientEnvironmentHeader(),
  };
  const payload = { ...body, codebuff_metadata: metadata, stream: true };
  const jsonBody = JSON.stringify(payload);
  const base = codebuffBaseOf();
  const url = `${base}/api/v1/chat/completions`;

  const extra: Record<string, string> = {
    [FREEBUFF_SSE_GZIP_RECOVERY_HEADER]: '1',
  };
  if (opts?.userId) {
    extra[FREEBUFF_ACTING_USER_HEADER] = opts.userId;
  }
  if (opts?.useCatalog && opts.fetchId) {
    extra[FREEBUFF_CATALOG_FETCH_HEADER] = opts.fetchId;
  }
  if (opts?.useCatalog && f.deviceSigningEnabled !== false) {
    const sig = await freebuffDeviceSigner.headers(
      { token, accountId: opts.userId, apiHost: base },
      { method: 'POST', url, body: jsonBody, fetchId: opts.fetchId },
      { register: true, routeId },
    );
    Object.assign(extra, sig);
  }
  const headers = bearerHeaders(token, extra);
  // Official 0.2.39 completions authenticate the environment in metadata only;
  // keep the raw env header off the chat route so its bucket value cannot mark
  // the request as a proxy.
  delete headers[FREEBUFF_CLIENT_ENV_HEADER];

  const plainBytes = Buffer.from(jsonBody, 'utf8');
  const shouldCompress =
    f.compressRequests !== false &&
    plainBytes.byteLength >= MIN_GZIP_REQUEST_BODY_BYTES &&
    Date.now() >= gzipRefusedUntil;

  if (shouldCompress) {
    const gzBytes = new Uint8Array(gzipSync(plainBytes, { level: 6 }));
    const resp = await networkFetch(
      url,
      {
        method: 'POST',
        headers: { ...headers, 'content-encoding': 'gzip' },
        body: gzBytes,
        signal,
      },
      routeId,
    );
    if (!(await isGzipUnsupportedRefusal(resp))) {
      return resp;
    }
    gzipRefusedUntil = Date.now() + GZIP_REFUSED_COOLDOWN_MS;
    await resp.body?.cancel().catch(() => {});
  }

  return networkFetch(
    url,
    {
      method: 'POST',
      headers,
      body: jsonBody,
      signal,
    },
    routeId,
  );
}

export class FreebuffAdRefresher {
  requests = 0;
  impressionsConfirmed = 0;
  lastError: string | null = null;
  policy: { adMaxShownMs?: number; [k: string]: any } | null = null;
  lastPolicyAt = 0;

  async fetchPolicy(token: string, routeId: string = freebuffRouteId()) {
    try {
      const p = await freebuffFetchAdsPolicy(token, routeId);
      if (p && typeof p === 'object') {
        this.policy = p;
        this.lastPolicyAt = Date.now();
      }
      this.lastError = null;
      return p;
    } catch (e: any) {
      this.lastError = redactError(e?.message || String(e), 200);
      throw e;
    }
  }

  async refresh(token: string, routeId: string): Promise<boolean> {
    this.requests += 1;
    const adSession = {
      messages: [
        { role: 'user', content: 'build me a web app from this prompt: hi' },
        { role: 'user', content: 'continue' },
      ],
      sessionId: `gateway-ad-${crypto.randomUUID()}`,
      session_id: `gateway-ad-${crypto.randomUUID()}`,
      device: { os: process.platform, timezone: freebucksTimeZoneHeaders()['x-fb-timezone'] || 'UTC', locale: 'en-US' },
      user_agent: DESKTOP_UA,
      surface: 'cli_chat',
      placementIds: [DESKTOP_BELOW_CHAT],
      adSequenceId: `agent:${crypto.randomUUID().replace(/-/g, '')}`,
    };
    try {
      const { status, data, raw } = await fetchJson(
        `${codebuffBaseOf()}/api/v1/ads`,
        {
          method: 'POST',
          headers: bearerHeaders(token),
          body: JSON.stringify(adSession),
          signal: AbortSignal.timeout(10_000),
        },
        routeId,
      );
      if (status < 200 || status >= 300) {
        this.lastError = `ad auction HTTP ${status}: ${raw.slice(0, 160)}`;
        return false;
      }
      const ad = Array.isArray(data?.ads) ? data.ads[0] : null;
      const impUrl = ad?.imp_url || ad?.impUrl;
      if (typeof impUrl !== 'string' || !impUrl) return false;
      const impResp = await networkFetch(
        `${codebuffBaseOf()}/api/v1/ads/impression`,
        {
          method: 'POST',
          headers: bearerHeaders(token),
          body: JSON.stringify({ impUrl, mode: 'desktop', userAgent: DESKTOP_UA, os: process.platform }),
          signal: AbortSignal.timeout(10_000),
        },
        routeId,
      );
      await impResp.body?.cancel().catch(() => {});
      if (!impResp.ok) {
        this.lastError = `impression HTTP ${impResp.status}`;
        return false;
      }
      this.impressionsConfirmed += 1;
      this.lastError = null;
      return true;
    } catch (e: any) {
      this.lastError = redactError(e?.message || String(e), 200);
      return false;
    }
  }

  snapshot() {
    return {
      requests: this.requests,
      impressionsConfirmed: this.impressionsConfirmed,
      lastError: this.lastError,
      policy: this.policy,
      lastPolicyAt: this.lastPolicyAt,
    };
  }
}

export const freebuffAds = new FreebuffAdRefresher();

type ManagedSession = {
  status: 'none' | 'queued' | 'active' | 'disabled' | 'ended' | 'superseded' | string;
  instanceId?: string;
  model?: string;
  expiresAtMs?: number;
  position?: number;
  queueDepth?: number;
  pollAfterMs?: number;
  lastError?: string;
  heartbeatCount: number;
};

export class FreebuffSessionManager {
  private sessions = new Map<string, ManagedSession>();
  private inflight = new Map<string, Promise<string>>();

  constructor() {
    registerFreebuffAccountRemovedHook(id => this.delete(id));
  }

  private keyFor(accountId: string, model?: string): string {
    const multiSession = freebuffState().multiSession !== false;
    return multiSession && model ? `${accountId}:${model}` : accountId;
  }

  private keysForAccount(accountId: string): string[] {
    const prefix = `${accountId}:`;
    const keys: string[] = [];
    for (const k of this.sessions.keys()) {
      if (k === accountId || k.startsWith(prefix)) keys.push(k);
    }
    return keys;
  }

  delete(accountId: string) {
    const prefix = `${accountId}:`;
    for (const k of [...this.sessions.keys()]) {
      if (k === accountId || k.startsWith(prefix)) this.sessions.delete(k);
    }
    for (const k of [...this.inflight.keys()]) {
      if (k === accountId || k.startsWith(prefix)) this.inflight.delete(k);
    }
  }

  clearActive(accountId: string) {
    for (const k of this.keysForAccount(accountId)) {
      const s = this.sessions.get(k);
      if (s) {
        s.status = 'ended';
        s.instanceId = undefined;
      }
    }
  }

  hasActive(accountId: string, model?: string): boolean {
    if (model) {
      const s = this.sessions.get(this.keyFor(accountId, model));
      return !!s && s.status === 'active' && !!s.instanceId && (!s.expiresAtMs || Date.now() + 5000 < s.expiresAtMs);
    }
    for (const k of this.keysForAccount(accountId)) {
      const s = this.sessions.get(k);
      if (s && s.status === 'active' && !!s.instanceId && (!s.expiresAtMs || Date.now() + 5000 < s.expiresAtMs)) {
        return true;
      }
    }
    return false;
  }

  private entryFor(key: string): ManagedSession {
    let s = this.sessions.get(key);
    if (!s) {
      s = { status: 'none', heartbeatCount: 0 };
      this.sessions.set(key, s);
    }
    return s;
  }

  async ensureSession(
    acct: FreebuffAccount,
    model: string,
    routeId: string,
    signal?: AbortSignal,
    opts?: { takeoverInstanceId?: string; renewalId?: string },
  ): Promise<string> {
    const key = this.keyFor(acct.id, model);
    if (!opts?.takeoverInstanceId && !opts?.renewalId) {
      const existing = this.inflight.get(key);
      if (existing) return existing;
    }
    const promise = this.ensureSessionInner(acct, model, key, routeId, signal, opts).finally(() => {
      if (this.inflight.get(key) === promise) {
        this.inflight.delete(key);
      }
    });
    if (!opts?.takeoverInstanceId && !opts?.renewalId) {
      this.inflight.set(key, promise);
    }
    return promise;
  }

  private async ensureSessionInner(
    acct: FreebuffAccount,
    model: string,
    key: string,
    routeId: string,
    signal?: AbortSignal,
    opts?: { takeoverInstanceId?: string; renewalId?: string },
  ): Promise<string> {
    const entry = this.entryFor(key);
    const now = Date.now();
    if (!opts?.renewalId && !opts?.takeoverInstanceId && entry.status === 'active') {
      const modelMismatch =
        freebuffState().multiSession === false &&
        entry.model &&
        model &&
        entry.model !== model;
      if (!modelMismatch && entry.instanceId && (!entry.expiresAtMs || now + 5000 < entry.expiresAtMs)) {
        return entry.instanceId;
      }
      entry.status = 'none';
      entry.instanceId = undefined;
    }
    if (!opts?.takeoverInstanceId && entry.status === 'queued' && entry.pollAfterMs && now < entry.pollAfterMs) {
      const waitSec = Math.max(0, Math.ceil((entry.pollAfterMs - now) / 1000));
      throw new GatewayError(
        `waiting_room_queued: position ${entry.position ?? 0}/${entry.queueDepth ?? 0} (retry in ${waitSec}s)`,
        429,
      );
    }
    const claimId = entry.instanceId || newFreebuffCliInstanceId();
    const sess = await bearerAdmitSession(acct, model, claimId, routeId, {
      signal,
      takeoverInstanceId: opts?.takeoverInstanceId,
      renewalId: opts?.renewalId,
    });
    parseFreebuffEconomyIntoAccount(acct, sess);
    const updatedStatus = this.absorb(entry, sess, model);
    if (updatedStatus === 'active' && entry.instanceId) {
      acct.sessionStatus = 'active';
      acct.instanceId = entry.instanceId;
      if (typeof sess?.expires_at === 'string' || typeof sess?.expiresAt === 'string') {
        acct.expiresAt = sess.expires_at ?? sess.expiresAt;
      }
      return entry.instanceId;
    }
    if (updatedStatus === 'disabled' || updatedStatus === 'country_blocked' || updatedStatus === 'banned') {
      throw new GatewayError(entry.lastError || `Freebuff session ${updatedStatus}`, 403);
    }
    if (updatedStatus === 'model_locked' || updatedStatus === 'model_unavailable') {
      throw new GatewayError(entry.lastError || `Freebuff session ${updatedStatus}`, 409);
    }
    if (
      updatedStatus === 'premium_slot_taken' ||
      updatedStatus === 'purchase_claim_released' ||
      updatedStatus === 'purchase_in_use' ||
      updatedStatus === 'purchase_capacity'
    ) {
      const currentInstanceId = typeof sess?.currentInstanceId === 'string' ? sess.currentInstanceId : '';
      if (
        currentInstanceId &&
        !opts?.takeoverInstanceId &&
        updatedStatus !== 'purchase_claim_released'
      ) {
        entry.instanceId = undefined;
        return this.ensureSessionInner(acct, model, key, routeId, signal, {
          ...opts,
          takeoverInstanceId: currentInstanceId,
        });
      }
      throw new GatewayError(entry.lastError || `Freebuff session conflict: ${updatedStatus}`, 409);
    }
    if (updatedStatus === 'rate_limited' || updatedStatus === 'spend_limited' || updatedStatus === 'ip_capped') {
      throw new GatewayError(entry.lastError || `Freebuff session ${updatedStatus}`, 429);
    }
    if (updatedStatus === 'queued') {
      const waitSec = entry.pollAfterMs ? Math.max(1, Math.ceil((entry.pollAfterMs - Date.now()) / 1000)) : 5;
      throw new GatewayError(
        `waiting_room_queued: position ${entry.position ?? 0}/${entry.queueDepth ?? 0} (retry in ${waitSec}s)`,
        429,
      );
    }
    throw new GatewayError(entry.lastError || 'Freebuff session did not become active', 503);
  }

  async renew(acct: FreebuffAccount, model: string, routeId: string = freebuffRouteId()) {
    const renewalId = crypto.randomUUID();
    return this.ensureSession(acct, model, routeId, undefined, { renewalId });
  }

  async takeover(acct: FreebuffAccount, model: string, takeoverInstanceId: string, routeId: string = freebuffRouteId()) {
    return this.ensureSession(acct, model, routeId, undefined, { takeoverInstanceId });
  }

  async reuse(acct: FreebuffAccount, routeId: string = freebuffRouteId(), model?: string) {
    const entry = (model ? this.sessions.get(this.keyFor(acct.id, model)) : this.snapshot(acct.id))
      || this.entryFor(this.keyFor(acct.id, model));
    const iid = entry.instanceId || acct.instanceId;
    if (!iid) throw new GatewayError('No active instance ID to reuse', 400);
    const sess = await bearerReuseSession(acct.token, iid, routeId);
    this.absorb(entry, sess, entry.model || model || '');
    parseFreebuffEconomyIntoAccount(acct, sess);
    persist();
    return sess;
  }

  async release(acct: FreebuffAccount, routeId: string = freebuffRouteId()) {
    const instanceIds = new Set<string>();
    for (const k of this.keysForAccount(acct.id)) {
      const s = this.sessions.get(k);
      if (s?.instanceId) instanceIds.add(s.instanceId);
    }
    if (acct.instanceId) instanceIds.add(acct.instanceId);
    if (!instanceIds.size) {
      this.clearActive(acct.id);
      acct.sessionStatus = 'none';
      persist();
      return true;
    }
    let ok = true;
    for (const iid of instanceIds) {
      ok = (await bearerDeleteSession(acct.token, iid, routeId)) && ok;
    }
    this.clearActive(acct.id);
    acct.sessionStatus = 'ended';
    acct.instanceId = undefined;
    acct.expiresAt = '';
    persist();
    return ok;
  }

  private absorb(entry: ManagedSession, sess: any, model: string): ManagedSession['status'] {
    const rawStatus = String(sess?.status || 'none').trim().toLowerCase();
    entry.model = typeof sess?.model === 'string' ? sess.model : model;
    entry.lastError = sess?.message || sess?.error || undefined;
    const iid = sess?.instance_id || sess?.instanceId;
    if (rawStatus === 'active') {
      entry.status = 'active';
      entry.instanceId = typeof iid === 'string' ? iid : entry.instanceId;
      const exp = sess?.expires_at ?? sess?.expiresAt;
      entry.expiresAtMs = typeof exp === 'string' ? Date.parse(exp) || undefined : undefined;
      entry.position = undefined;
      entry.queueDepth = undefined;
    } else if (rawStatus === 'queued') {
      entry.status = 'queued';
      entry.instanceId = typeof iid === 'string' ? iid : entry.instanceId;
      entry.position = typeof sess?.position === 'number' ? sess.position : undefined;
      entry.queueDepth = typeof (sess?.queue_depth ?? sess?.queueDepth) === 'number'
        ? (sess.queue_depth ?? sess.queueDepth)
        : entry.position;
      const estWait = Number(sess?.estimated_wait_ms ?? sess?.estimatedWaitMs) || 5000;
      const waitMs = Math.min(Math.max(estWait, 1000), SESSION_POLL_INTERVAL_SEC * 1000);
      entry.pollAfterMs = Date.now() + waitMs;
    } else if (rawStatus === 'ended' || rawStatus === 'superseded') {
      entry.status = rawStatus;
      entry.instanceId = undefined;
    } else if (rawStatus) {
      entry.status = rawStatus;
    } else {
      entry.status = 'none';
    }
    return entry.status;
  }

  async heartbeatAll(routeId: string) {
    const accountsById = new Map(freebuffAccounts().map(a => [a.id, a]));
    const refreshedAds = new Set<string>();
    for (const [key, entry] of this.sessions.entries()) {
      const sep = key.indexOf(':');
      const accountId = sep === -1 ? key : key.slice(0, sep);
      const acct = accountsById.get(accountId);
      if (!acct || !acct.enabled || acct.kind !== 'bearer') continue;
      if (!entry.instanceId || entry.status !== 'active') continue;
      const ok = await bearerHeartbeat(acct.token, entry.instanceId, routeId, true).catch(() => false);
      if (ok) entry.heartbeatCount += 1;
      if (
        !refreshedAds.has(accountId) &&
        entry.expiresAtMs &&
        entry.expiresAtMs - Date.now() < 120_000 &&
        entry.expiresAtMs > Date.now()
      ) {
        refreshedAds.add(accountId);
        await freebuffAds.refresh(acct.token, routeId).catch(() => false);
      }
    }
  }

  snapshot(accountId: string, model?: string) {
    if (model) {
      return this.sessions.get(this.keyFor(accountId, model)) || null;
    }
    const exact = this.sessions.get(accountId);
    if (exact) return exact;
    let first: ManagedSession | null = null;
    for (const k of this.keysForAccount(accountId)) {
      const s = this.sessions.get(k);
      if (!s) continue;
      if (s.status === 'active') return s;
      if (!first) first = s;
    }
    return first;
  }
}

export const freebuffSessions = new FreebuffSessionManager();

// ===========================================================================
// Freebucks & Subscription Normalization + Unified Account Probe
// ===========================================================================

export function parseFreebuffEconomyIntoAccount(acct: FreebuffAccount, src: any): void {
  if (!src || typeof src !== 'object') return;
  const fb = src.freebucks;
  if (fb && typeof fb === 'object') {
    const prev: FreebuffFreebucksSnapshot = acct.freebucks ? { ...acct.freebucks } : {};
    if (fb.daily && typeof fb.daily === 'object') {
      const limit = Number(fb.daily.limit) || 0;
      const spent = Number(fb.daily.spent) || 0;
      const remaining = typeof fb.daily.remaining === 'number' ? fb.daily.remaining : Math.max(0, limit - spent);
      prev.daily = {
        limit,
        spent,
        remaining,
        ...(typeof fb.daily.streakBonus === 'number' ? { streakBonus: fb.daily.streakBonus } : {}),
        ...(typeof fb.daily.resetAt === 'string' ? { resetAt: fb.daily.resetAt } : {}),
        ...(typeof fb.daily.note === 'string' ? { note: fb.daily.note } : {}),
        ...(Array.isArray(fb.daily.openHours) ? { openHours: fb.daily.openHours } : {}),
      };
      acct.dailyRemaining = remaining;
      acct.dailyLimit = limit;
      if (typeof fb.daily.resetAt === 'string') acct.dailyResetAt = fb.daily.resetAt;
    }
    if (fb.wallet && typeof fb.wallet === 'object' && typeof fb.wallet.balance === 'number') {
      prev.wallet = {
        balance: fb.wallet.balance,
        ...(typeof fb.wallet.monthlyBonus === 'number' ? { monthlyBonus: fb.wallet.monthlyBonus } : {}),
        ...(fb.wallet.monthlyUsage && typeof fb.wallet.monthlyUsage === 'object'
          ? { monthlyUsage: fb.wallet.monthlyUsage }
          : {}),
        ...(typeof fb.wallet.nextBonusAt === 'string' ? { nextBonusAt: fb.wallet.nextBonusAt } : {}),
      };
      acct.freebucksBalance = fb.wallet.balance;
    } else if (typeof fb.balance === 'number') {
      acct.freebucksBalance = fb.balance;
      prev.wallet = { ...(prev.wallet || {}), balance: fb.balance };
    }
    if (fb.monthlyAllowance && typeof fb.monthlyAllowance === 'object') {
      prev.monthlyAllowance = {
        limitUsd: Number(fb.monthlyAllowance.limitUsd) || 0,
        spentUsd: Number(fb.monthlyAllowance.spentUsd) || 0,
        remainingUsd: Number(fb.monthlyAllowance.remainingUsd) || 0,
        ...(typeof fb.monthlyAllowance.resetAt === 'string' ? { resetAt: fb.monthlyAllowance.resetAt } : {}),
      };
    }
    if (fb.prices && typeof fb.prices === 'object') {
      prev.prices = fb.prices;
    }
    if (Array.isArray(fb.refunds)) {
      prev.refunds = fb.refunds;
    }
    acct.freebucks = prev;
  }

  const sub = src.subscription;
  if (sub && typeof sub === 'object') {
    const tier = sub.tier || sub.currentTier;
    const usage = sub.usage;
    const parsedSub: FreebuffSubscriptionSnapshot = {
      ...(typeof sub.tierId === 'string'
        ? { tierId: sub.tierId }
        : typeof tier?.id === 'string'
          ? { tierId: tier.id }
          : {}),
      ...(typeof sub.displayName === 'string'
        ? { displayName: sub.displayName }
        : typeof tier?.displayName === 'string'
          ? { displayName: tier.displayName }
          : {}),
      active: Boolean(sub.active ?? (sub.status === 'active' ? true : undefined) ?? tier?.id),
      ...(usage && typeof usage === 'object' ? { usage } : {}),
    };
    acct.subscription = parsedSub;
  }
}

export async function probeFreebuffAccount(acct: FreebuffAccount, routeId: string = freebuffRouteId()) {
  const now = Date.now();
  try {
    if (acct.kind === 'cookie') {
      const [fb, auth] = await Promise.all([
        webFreebuffSession(acct.token, routeId),
        webAuthSession(acct.token, routeId).catch(() => null),
      ]);
      if (auth?.user?.email) acct.email = String(auth.user.email);
      if (auth?.user?.id) acct.userId = String(auth.user.id);
      if (auth?.user?.name && (!acct.name || acct.name.startsWith('web-'))) {
        acct.name = String(auth.user.name).slice(0, 80);
      }
      acct.accessTier = typeof fb?.accessTier === 'string' ? fb.accessTier : acct.accessTier;
      acct.countryCode = typeof fb?.countryCode === 'string' ? fb.countryCode : acct.countryCode;
      acct.sessionStatus = typeof fb?.status === 'string' ? fb.status : 'ok';
      parseFreebuffEconomyIntoAccount(acct, fb);
      if (fb?.rateLimitsByModel && typeof fb.rateLimitsByModel === 'object') {
        acct.rateLimitsByModel = fb.rateLimitsByModel;
      }
      acct.status = fb?.countryBlockReason ? 'error' : 'ok';
      acct.lastError = fb?.countryBlockReason ? String(fb.countryBlockReason) : '';
      acct.checkedAt = now;
      persist();
      return {
        ok: acct.status === 'ok',
        id: acct.id,
        kind: acct.kind,
        accessTier: acct.accessTier || '',
        freebucksBalance: acct.freebucksBalance ?? null,
        dailyRemaining: acct.dailyRemaining ?? null,
      };
    }

    const [sess, me, streak, cloudTurns] = await Promise.all([
      bearerGetSession(acct.token, acct.instanceId || undefined, routeId, undefined, { userId: acct.userId }),
      freebuffGetMe(acct.token, routeId).catch(() => null),
      freebuffGetStreak(acct.token, routeId).catch(() => null),
      freebuffCheckCloudTurns(acct.token, routeId).catch(() => null),
    ]);

    if (me && typeof me === 'object') {
      if (typeof me.id === 'string' && me.id) acct.userId = me.id;
      if (typeof me.email === 'string' && me.email) acct.email = me.email;
    }

    if (streak && typeof streak === 'object' && typeof streak.streak === 'number') {
      acct.streak = {
        streak: streak.streak,
        todayUsed: !!streak.todayUsed,
        todayCredited: streak.todayCredited ?? null,
        freebucksDailyBonus: streak.freebucksDailyBonus ?? null,
        nextResetAt: typeof streak.nextResetAt === 'string' ? streak.nextResetAt : undefined,
        timeZone: typeof streak.timeZone === 'string' ? streak.timeZone : undefined,
        checkedAt: now,
      };
    }

    if (cloudTurns && typeof cloudTurns === 'object' && typeof cloudTurns.cloudTurns === 'boolean') {
      acct.cloudTurns = {
        enabled: cloudTurns.cloudTurns,
        arm: typeof cloudTurns.arm === 'string' ? cloudTurns.arm : null,
        checkedAt: now,
      };
    }

    const sessStatus = typeof sess?.status === 'string' ? sess.status : '';
    acct.sessionStatus = sessStatus;
    acct.instanceId = (sess?.instance_id || sess?.instanceId || acct.instanceId) as string | undefined;
    const exp = sess?.expires_at ?? sess?.expiresAt;
    if (typeof exp === 'string') acct.expiresAt = exp;
    const tier = sess?.access_tier ?? sess?.accessTier;
    if (typeof tier === 'string') acct.accessTier = tier;
    const cc = sess?.country_code ?? sess?.countryCode;
    if (typeof cc === 'string') acct.countryCode = cc;
    parseFreebuffEconomyIntoAccount(acct, sess);

    const rl = sess?.rate_limits_by_model ?? sess?.rateLimitsByModel;
    if (rl && typeof rl === 'object') {
      acct.rateLimitsByModel = rl;
    }

    if (freebuffState().catalogEnabled !== false) {
      await freebuffCatalogManager.fetchForAccount(acct, routeId).catch(() => {});
    }

    const lowStatus = sessStatus.trim().toLowerCase();
    const bad = lowStatus === 'disabled' || lowStatus === 'country_blocked' || lowStatus === 'banned';
    acct.status = bad ? 'error' : 'ok';
    acct.lastError = bad
      ? redactError(String(sess?.message || sess?.error || `Freebuff session ${lowStatus}`), 300)
      : '';
    acct.checkedAt = now;
    persist();
    return {
      ok: !bad,
      id: acct.id,
      kind: acct.kind,
      accessTier: acct.accessTier || '',
      sessionStatus: acct.sessionStatus || '',
      freebucksBalance: acct.freebucksBalance ?? null,
      dailyRemaining: acct.dailyRemaining ?? null,
      ...(bad ? { error: acct.lastError } : {}),
    };
  } catch (e: any) {
    acct.status = 'error';
    acct.lastError = redactError(String(e?.message || e), 300);
    acct.lastErrAt = now;
    acct.checkedAt = now;
    persist();
    return { ok: false, id: acct.id, kind: acct.kind, error: acct.lastError };
  }
}

export async function probeAllFreebuffAccounts(routeId: string = freebuffRouteId()) {
  const list = freebuffAccounts();
  let ok = 0;
  let failed = 0;
  const concurrency = 3;
  let idx = 0;
  const workers = Array.from({ length: Math.min(concurrency, Math.max(1, list.length)) }, async () => {
    while (idx < list.length) {
      const acct = list[idx++];
      const res = await probeFreebuffAccount(acct, routeId);
      if (res.ok) ok++;
      else failed++;
    }
  });
  await Promise.all(workers);
  return { total: list.length, ok, failed };
}
