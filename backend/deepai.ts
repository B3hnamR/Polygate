import { AsyncLocalStorage } from 'node:async_hooks';
import type { IncomingMessage, ServerResponse } from 'node:http';
import { GatewayError } from './queue';
import { settings, persist, redactError, DEEPAI_ID } from './state';
import { logEvent } from './logbook';
import { routeForProvider, routeAfter, providerSwitches } from './transport';
import { cancellable } from './cancel';
import {
  FALLBACK_DEEPAI_MODEL,
  THEOS_FALLBACK_QUOTA_LOCK_MS,
  ADMISSION_WAIT_MS,
  ADMISSION_POLL_MS,
  acquireAccountSlot,
  bindStickyAccount,
  buildDeepaiHeaders,
  captureCheckInFromPayload,
  deepaiAccounts,
  deepaiFetch,
  deepaiLane,
  deepaiModelUrl,
  deepaiOrigin,
  deepaiProvider,
  deepaiRouteId,
  deepaiState,
  detectLane,
  dropStickyAccount,
  ensureCheckIn,
  getDeepaiModelMeta,
  hasFreeAccountSlot,
  isDailyQuotaText,
  isTransientDeepaiError,
  modelRequiresQuota,
  noteDeepaiRelay,
  parseDeepaiErrorResponse,
  parseRefreshAt,
  pickDeepaiAccount,
  probeAccountTheos,
  publicDeepaiAccount,
  releaseAccountSlot,
  setDeepaiCatalogMeta,
  type DeepaiModelMeta,
  type ParsedDeepaiError,
} from './deepai-pool';
import {
  DEFAULT_CONTEXT_BODY_BYTES,
  ShapeMemory,
  chatBodyFallback,
  chatToResponsesPayload,
  compactChatBody,
  effectiveContextWindow,
  ensureSystemMessage,
  isDesktopShape400,
  responsesToChatSse,
} from './deepai-shape';
import { proofCallTag } from './deepai-proof';
import { fetchDeepaiUsageSummary } from './deepai-auth';
import type { DeepaiAccount, Model, Provider, Route } from './types';
import type { GenerationAccounting } from './providers';

export type DeepaiCallerContext = {
  protocol?: string;
  clientKeyId?: string;
  sessionAffinity?: string;
  group?: string;
};

export const deepaiRequestContext = new AsyncLocalStorage<DeepaiCallerContext>();
const shapeMemory = new ShapeMemory();

export function __resetDeepaiShapeMemory() {
  shapeMemory.clear();
  theosCache.clear();
}

type TheosCacheEntry = {
  checkedAt: number;
  payload: any;
};
const THEOS_CACHE_TTL_MS = 10 * 60_000;
const theosCache = new Map<string, TheosCacheEntry>();

function sseLineHasError(line: string): boolean {
  if (!line.startsWith('data:')) return false;
  const raw = line.slice(5).replace(/^ /, '').trim();
  if (!raw || raw === '[DONE]') return false;
  try {
    const obj = JSON.parse(raw);
    const t = String(obj?.type || '');
    return t === 'response.failed' || t === 'error' || !!obj?.error;
  } catch {
    return false;
  }
}

async function inspectDeepaiSseStart(res: Response): Promise<{ ok: true; response: Response } | { ok: false; rawText: string }> {
  if (!res.body) return { ok: true, response: res };
  const reader = res.body.getReader();
  const decoder = new TextDecoder();
  const buffered: Uint8Array[] = [];
  let bufferedBytes = 0;
  let scan = '';

  const rebuild = () => {
    let idx = 0;
    const body = new ReadableStream<Uint8Array>({
      async pull(controller) {
        if (idx < buffered.length) {
          controller.enqueue(buffered[idx++]);
          return;
        }
        const { done, value } = await reader.read();
        if (done) {
          controller.close();
          return;
        }
        controller.enqueue(value);
      },
      cancel(reason) {
        return reader.cancel(reason);
      },
    });
    return new Response(body, { status: res.status, statusText: res.statusText, headers: res.headers });
  };

  const inspectBlock = (block: string): { decided: boolean; errorRaw?: string } => {
    const raw = block
      .split('\n')
      .filter(l => l.startsWith('data:'))
      .map(l => l.slice(5).replace(/^ /, ''))
      .join('\n')
      .trim();
    if (!raw) return { decided: false };
    if (raw === '[DONE]') return { decided: true };
    let obj: any;
    try { obj = JSON.parse(raw); } catch { return { decided: true }; }
    const type = String(obj?.type || '');
    if (type === 'response.failed' || type === 'error' || obj?.error) {
      const errObj = obj?.response?.error
        ? { error: obj.response.error }
        : obj?.error
          ? { error: obj.error }
          : { error: { message: obj?.message || 'Upstream stream error' } };
      return { decided: true, errorRaw: JSON.stringify(errObj) };
    }
    if (type === 'response.created' || type === 'response.in_progress') {
      return { decided: false };
    }
    return { decided: true };
  };

  try {
    while (bufferedBytes < 8192) {
      const { done, value } = await reader.read();
      if (value) {
        buffered.push(value);
        bufferedBytes += value.byteLength;
        // CR and LF may arrive in different reads.
        scan = (scan + decoder.decode(value, { stream: true })).replace(/\r\n/g, '\n');
      }
      if (done) {
        scan += decoder.decode().replace(/\r\n/g, '\n');
      }
      let pos: number;
      while ((pos = scan.indexOf('\n\n')) >= 0) {
        const block = scan.slice(0, pos);
        scan = scan.slice(pos + 2);
        const verdict = inspectBlock(block);
        if (verdict.errorRaw) {
          void reader.cancel().catch(() => {});
          return { ok: false, rawText: verdict.errorRaw };
        }
        if (verdict.decided) {
          return { ok: true, response: rebuild() };
        }
      }
      if (done) {
        if (scan.trim()) {
          const verdict = inspectBlock(scan);
          if (verdict.errorRaw) {
            return { ok: false, rawText: verdict.errorRaw };
          }
        }
        return { ok: true, response: rebuild() };
      }
    }
    return { ok: true, response: rebuild() };
  } catch (e) {
    void reader.cancel(e).catch(() => {});
    throw e;
  }
}

function wrapResponseBodySlot(res: Response, acct: DeepaiAccount, affinity: string, trackSseOutcome = false): Response {
  let released = false;
  const release = () => {
    if (!released) {
      released = true;
      releaseAccountSlot(acct.id);
    }
  };
  if (!trackSseOutcome) {
    recordAccountSuccess(acct);
    bindStickyAccount(affinity, acct.id);
  }
  if (!res.body) {
    release();
    return res;
  }
  const reader = res.body.getReader();
  const decoder = trackSseOutcome ? new TextDecoder() : null;
  let sseTail = '';
  let sawStreamError = false;
  const body = new ReadableStream<Uint8Array>({
    async pull(controller) {
      try {
        const { done, value } = await reader.read();
        if (done) {
          if (trackSseOutcome) {
            if (decoder) sseTail += decoder.decode();
            if (sseTail && sseLineHasError(sseTail.trim())) sawStreamError = true;
            if (sawStreamError) {
              acct.failures = (acct.failures || 0) + 1;
              dropStickyAccount(affinity, acct.id);
              persist();
            } else {
              recordAccountSuccess(acct);
              bindStickyAccount(affinity, acct.id);
            }
          }
          release();
          controller.close();
          return;
        }
        if (trackSseOutcome && decoder && !sawStreamError) {
          sseTail = (sseTail + decoder.decode(value, { stream: true })).replace(/\r\n/g, '\n');
          let nl: number;
          while ((nl = sseTail.indexOf('\n')) >= 0) {
            const line = sseTail.slice(0, nl);
            sseTail = sseTail.slice(nl + 1);
            if (sseLineHasError(line)) {
              sawStreamError = true;
              break;
            }
          }
        }
        controller.enqueue(value);
      } catch (e) {
        if (trackSseOutcome) {
          acct.failures = (acct.failures || 0) + 1;
          dropStickyAccount(affinity, acct.id);
          persist();
        }
        release();
        controller.error(e);
      }
    },
    cancel(reason) {
      release();
      return reader.cancel(reason);
    },
  });
  return new Response(body, { status: res.status, statusText: res.statusText, headers: res.headers });
}

async function finalizeOkResponse(
  res: Response,
  acct: DeepaiAccount,
  affinity: string,
  isResponses: boolean,
  upstreamModelId: string,
): Promise<{ ok: true; response: Response } | { ok: false; rawText: string; status: number; headers: Headers }> {
  const isSse = /text\/event-stream/i.test(res.headers.get('content-type') || '');
  if (!isSse) {
    const guarded = wrapResponseBodySlot(res, acct, affinity, false);
    return { ok: true, response: isResponses ? await responsesToChatSse(guarded, upstreamModelId) : guarded };
  }
  const inspected = await inspectDeepaiSseStart(res);
  if (!inspected.ok) {
    const headers = new Headers({'content-type':'application/json; charset=utf-8'});
    const retry = res.headers.get('retry-after');
    if (retry) headers.set('retry-after', retry);
    return { ok: false, rawText: inspected.rawText, status: 502, headers };
  }
  const converted = isResponses ? await responsesToChatSse(inspected.response, upstreamModelId) : inspected.response;
  return { ok: true, response: wrapResponseBodySlot(converted, acct, affinity, true) };
}

function sleepAbortable(ms: number, signal?: AbortSignal): Promise<void> {
  if (ms <= 0) return Promise.resolve();
  return new Promise((resolve, reject) => {
    if (signal?.aborted) { reject(signal.reason || new GatewayError('Client disconnected', 499, 'client_closed_request')); return; }
    const timer = setTimeout(() => {
      signal?.removeEventListener('abort', onAbort);
      resolve();
    }, ms);
    timer.unref?.();
    const onAbort = () => {
      clearTimeout(timer);
      reject(signal?.reason || new GatewayError('Client disconnected', 499, 'client_closed_request'));
    };
    signal?.addEventListener('abort', onAbort, { once: true });
  });
}

function parseRetryAfterMs(headers: Headers, fallbackMs = 2000): number {
  const raw = (headers.get('retry-after') || '').trim();
  if (!raw) return fallbackMs;
  const sec = Number.parseInt(raw, 10);
  if (!Number.isFinite(sec)) return fallbackMs;
  return Math.max(1000, Math.min(30_000, sec * 1000));
}

function catalogEntryFromMeta(m: DeepaiModelMeta) {
  return {
    id: m.id,
    name: m.name,
    context_length: m.effectiveContext,
    maxOutput: m.maxTokens,
    reasoning: m.reasoning,
    tool_call: true,
    modalities: { input: m.input },
  };
}

export async function deepaiCatalog(_provider: Provider, routeId?: string) {
  const enabledAccts = deepaiAccounts().filter(a => a.enabled);
  const picked = pickDeepaiAccount({}).account || enabledAccts[0];
  if (!picked) {
    setDeepaiCatalogMeta([FALLBACK_DEEPAI_MODEL]);
    return [catalogEntryFromMeta(FALLBACK_DEEPAI_MODEL)];
  }

  const effectiveRoute = deepaiRouteId(routeId);
  const fetchCatalog = () => deepaiFetch(deepaiModelUrl('/models'), {
    method: 'GET',
    headers: buildDeepaiHeaders(picked),
    signal: cancellable(15_000),
  }, effectiveRoute);

  const beforeLane = deepaiLane();
  let res: Response;
  try {
    res = await fetchCatalog();
  } catch (e: any) {
    setDeepaiCatalogMeta([FALLBACK_DEEPAI_MODEL]);
    throw new GatewayError(`Failed to reach DeepAI model catalog: ${redactError(e?.message || String(e), 200)}`, 502);
  }

  let rawText = await res.text().catch(() => '');
  if (!res.ok) {
    const err = parseDeepaiErrorResponse(res.status, rawText, res.headers.get('content-type') || '');
    if (res.status === 426 || err.code === 'lane_version_unsupported') {
      const detected = await detectLane(picked, effectiveRoute);
      if (detected.lane && detected.lane !== beforeLane) {
        try {
          res = await fetchCatalog();
          rawText = await res.text().catch(() => '');
        } catch (e: any) {
          setDeepaiCatalogMeta([FALLBACK_DEEPAI_MODEL]);
          throw new GatewayError(`Failed to reach DeepAI model catalog: ${redactError(e?.message || String(e), 200)}`, 502);
        }
      }
    }
  }
  if (!res.ok) {
    const err = parseDeepaiErrorResponse(res.status, rawText, res.headers.get('content-type') || '');
    throw new GatewayError(`DeepAI catalog HTTP ${res.status}: ${err.message}`, 502);
  }

  let parsed: any;
  try { parsed = JSON.parse(rawText); } catch {
    throw new GatewayError('DeepAI model catalog returned invalid JSON', 502);
  }
  const rawList: any[] = Array.isArray(parsed?.models) ? parsed.models : Array.isArray(parsed?.data) ? parsed.data : [];
  const seen = new Set<string>();
  const metas: DeepaiModelMeta[] = [];
  for (const item of rawList) {
    const id = String(item?.id || '').trim();
    if (!id || seen.has(id)) continue;
    if (item?.available === false) continue;
    seen.add(id);
    const rawContext = Number(item?.contextWindow ?? item?.context_length ?? 0) || 0;
    const inputs = Array.isArray(item?.input) ? item.input.map(String) : ['text'];
    metas.push({
      id,
      name: String(item?.name || id),
      api: String(item?.api || 'openai-completions'),
      reasoning: item?.reasoning !== false,
      input: inputs.length ? inputs : ['text'],
      contextWindow: rawContext,
      effectiveContext: effectiveContextWindow(id, rawContext),
      maxTokens: Number(item?.maxTokens ?? item?.max_output_tokens ?? 131072) || 131072,
      premier: !!item?.premier,
      theosPerRequest: item?.theosPerRequest !== undefined ? String(item.theosPerRequest) : '0',
      available: true,
    });
  }
  if (!metas.length) {
    setDeepaiCatalogMeta([FALLBACK_DEEPAI_MODEL]);
    return [catalogEntryFromMeta(FALLBACK_DEEPAI_MODEL)];
  }
  setDeepaiCatalogMeta(metas);
  return metas.map(catalogEntryFromMeta);
}

type UpstreamAction =
  | 'block_and_retry'
  | 'block_and_return'
  | 'return'
  | 'probe_lane'
  | 'quota_exhausted'
  | 'wait_capacity'
  | 'shape_fallback'
  | 'retry_other';

export function classifyUpstreamError(err: ParsedDeepaiError, bodyText: string, endpointPath: string): UpstreamAction {
  if (err.code === 'email_unverified') return 'block_and_retry';
  if (err.code === 'social_login_required') return 'block_and_return';
  if (err.code === 'machine_required') return 'return';
  if (err.status === 426 || err.code === 'lane_version_unsupported') return 'probe_lane';
  if (err.code === 'theos_exhausted' || isDailyQuotaText(bodyText)) return 'quota_exhausted';
  if (err.status === 409 && err.code === 'session_busy') return 'wait_capacity';
  if (endpointPath === '/chat/completions' && isDesktopShape400(err.status, bodyText, err.code)) return 'shape_fallback';
  if (err.status === 401 || err.status === 403 || err.status === 429 || err.status >= 500) return 'retry_other';
  return 'return';
}

function sameAccountRetryable(status: number): boolean {
  return status === 500 || status === 502 || status === 503 || status === 504;
}

function recordAccountFailure(account: DeepaiAccount, status: number, bodyText: string, err: ParsedDeepaiError) {
  if (isTransientDeepaiError(status, bodyText, err.code)) {
    account.failures = (account.failures || 0) + 1;
    persist();
    return;
  }
  account.status = 'error';
  account.lastError = redactError(err.message, 240);
  account.lastErrAt = Date.now();
  account.failures = (account.failures || 0) + 1;
  persist();
}

function recordAccountSuccess(account: DeepaiAccount) {
  const dirty = account.status !== 'ok' || (account.failures || 0) > 0 || !!account.lastError;
  account.lastUsed = Date.now();
  account.status = 'ok';
  account.failures = 0;
  account.lastError = '';
  if (dirty) persist();
}

function noAccountError(group: string, requireQuota: boolean): GatewayError {
  const accts = deepaiAccounts();
  if (!accts.length) {
    return new GatewayError('No DeepAI account configured. Sign in, import desktop credentials, or add an API key in DeepAI.', 503, 'models_unavailable');
  }
  const now = Date.now();
  const inGroup = group ? accts.filter(a => (a.group || 'default').toLowerCase() === group.toLowerCase()) : accts;
  if (!inGroup.length) {
    return new GatewayError(`No DeepAI account exists in group "${group}".`, 503, 'models_unavailable');
  }
  if (inGroup.every(a => !a.enabled)) {
    return new GatewayError('All DeepAI accounts are disabled.', 503, 'models_unavailable');
  }
  if (inGroup.every(a => !a.enabled || a.status === 'blocked')) {
    return new GatewayError('All eligible DeepAI accounts are blocked by upstream policy (social_login_required / email_unverified).', 403, 'account_blocked');
  }
  if (inGroup.every(a => !a.enabled || a.status === 'blocked' || (a.quotaUntil && a.quotaUntil > now))) {
    return new GatewayError('All DeepAI accounts have exhausted their daily Theos quota.', 429, 'insufficient_quota');
  }
  if (requireQuota) {
    return new GatewayError('No DeepAI account has positive Theos balance remaining for this paid model.', 429, 'insufficient_quota');
  }
  return new GatewayError('No eligible DeepAI account is available right now.', 503, 'models_unavailable');
}

function jsonErrorResponse(status: number, type: string, message: string, retryAfterSec?: number): Response {
  const headers: Record<string, string> = { 'content-type': 'application/json; charset=utf-8' };
  if (retryAfterSec && retryAfterSec > 0) headers['retry-after'] = String(retryAfterSec);
  return new Response(JSON.stringify({ error: { type, code: type, message } }), { status, headers });
}

export async function deepaiChat(
  provider: Provider,
  model: Model,
  body: any,
  signal: AbortSignal,
  routeId: string,
  session: string,
  accounting?: GenerationAccounting,
): Promise<Response> {
  const callerCtx = deepaiRequestContext.getStore() || {};
  const affinity = (callerCtx.sessionAffinity || session || '').trim();
  const group = (callerCtx.group || '').trim();
  const clientKeyId = callerCtx.clientKeyId || '';
  const meta = getDeepaiModelMeta(model.upstreamId);
  const isResponses = meta?.api === 'openai-responses';
  const endpointPath = isResponses ? '/responses' : '/chat/completions';
  const requireQuota = modelRequiresQuota(model.upstreamId);
  const cfg = deepaiState();
  const reqSignal = (cfg.requestTimeoutMs && cfg.requestTimeoutMs > 0)
    ? AbortSignal.any([signal, AbortSignal.timeout(cfg.requestTimeoutMs)])
    : signal;

  let outbound: Record<string, any> = isResponses
    ? chatToResponsesPayload(body, model.upstreamId)
    : { ...body, model: model.upstreamId, stream: true };

  if (!isResponses && cfg.presetDesktopShape && clientKeyId && shapeMemory.needed(clientKeyId)) {
    const ensured = ensureSystemMessage(outbound);
    if (ensured.inserted) outbound = ensured.payload;
  }

  const limitBytes = cfg.contextBodyBytes ?? DEFAULT_CONTEXT_BODY_BYTES;
  if (!isResponses) {
    const fit = compactChatBody(outbound, limitBytes);
    outbound = fit.payload;
    if (fit.changed) {
      logEvent('info', 'requests', `Compacted DeepAI request for ${model.id}: ${fit.bytes} bytes (${fit.dropped} dropped, ${fit.truncated} truncated)`, { model: model.id });
    }
    if (limitBytes > 0 && fit.bytes > limitBytes && cfg.bodyCapMode === 'reject') {
      throw new GatewayError(
        `Request body (${fit.bytes} bytes) exceeds DeepAI's ${limitBytes}-byte context boundary even after compaction.`,
        400,
        'invalid_request_error',
      );
    }
  } else {
    const rawBytes = Buffer.byteLength(JSON.stringify(outbound), 'utf8');
    if (limitBytes > 0 && rawBytes > limitBytes && cfg.bodyCapMode === 'reject') {
      throw new GatewayError(
        `Request body (${rawBytes} bytes) exceeds DeepAI's ${limitBytes}-byte context boundary.`,
        400,
        'invalid_request_error',
      );
    }
  }

  const accts = deepaiAccounts();
  if (!accts.length) {
    const err = noAccountError(group, requireQuota);
    return jsonErrorResponse(err.status, err.type || 'models_unavailable', err.message);
  }

  let currentRoute: Route | undefined = settings.routes.find(r => r.id === routeId) || (() => {
    try { return routeForProvider(provider, model.id, true); } catch { return undefined; }
  })();
  const triedRoutes: string[] = currentRoute ? [currentRoute.id] : [];

  const maxTries = Math.max(1, Math.min(accts.length + 3, (cfg.maxRetries ?? 2) + 1));
  const exclude = new Set<string>();
  const sameRetried = new Set<string>();
  const waitedBusy = new Set<string>();
  let retrySameId = '';
  let laneProbed = false;
  let lastResponse: Response | undefined;
  let lastError: Error | undefined;
  const deadline = Date.now() + ADMISSION_WAIT_MS;

  for (let i = 0; i < maxTries; i++) {
    if (reqSignal.aborted) throw reqSignal.reason || new GatewayError('Client disconnected', 499, 'client_closed_request');

    const preferAccountId = retrySameId || undefined;
    retrySameId = '';
    const pick = pickDeepaiAccount({ exclude, group, affinity, requireQuota, preferAccountId });
    if (!pick.hasEligible) break;
    if (pick.allBusy || !pick.account) {
      if (Date.now() >= deadline) {
        return jsonErrorResponse(429, 'rate_limited', 'All DeepAI accounts are currently at concurrency capacity', 2);
      }
      await sleepAbortable(ADMISSION_POLL_MS, reqSignal);
      i--;
      continue;
    }

    const acct = pick.account;
    if (!acquireAccountSlot(acct.id)) {
      if (Date.now() >= deadline) {
        return jsonErrorResponse(429, 'rate_limited', 'All DeepAI accounts are currently at concurrency capacity', 2);
      }
      await sleepAbortable(ADMISSION_POLL_MS, reqSignal);
      i--;
      continue;
    }

    let slotReleased = false;
    const releaseOnce = () => {
      if (!slotReleased) {
        slotReleased = true;
        releaseAccountSlot(acct.id);
      }
    };

    try {
      const activeRouteId = currentRoute?.id || routeId;
      const activeRouteName = currentRoute?.name || activeRouteId;

      await ensureCheckIn(acct, { routeId: activeRouteId, signal: reqSignal });
      if (reqSignal.aborted) throw reqSignal.reason || new GatewayError('Client disconnected', 499, 'client_closed_request');

      noteDeepaiRelay(acct.id);

      const prepareRequest = async (reqPayload: Record<string, any>) => {
        const serialized = JSON.stringify(reqPayload);
        const bodyBuf = Buffer.from(serialized, 'utf8');
        const inputEst = Math.ceil(serialized.length / 4);
        const callProof = await proofCallTag(cfg.proofMode, cfg.proofHelper, {
          nonce: acct.checkInNonce || '',
          body: bodyBuf,
        });
        const headers = buildDeepaiHeaders(acct, {
          affinity,
          ...(callProof ? { proof: callProof } : {}),
        });
        accounting?.before(reqPayload, inputEst, activeRouteName, acct.id);
        return { serialized, headers };
      };

      const prepared = await prepareRequest(outbound);
      let activeStatus: number;
      let activeHeaders: Headers;
      let activeRaw: string;

      let res: Response;
      try {
        res = await deepaiFetch(deepaiModelUrl(endpointPath), {
          method: 'POST',
          headers: prepared.headers,
          body: prepared.serialized,
          signal: reqSignal,
        }, activeRouteId);
        if (res.ok) {
          const finalized = await finalizeOkResponse(res, acct, affinity, isResponses, model.upstreamId);
          if (finalized.ok) {
            slotReleased = true; // Ownership of slot moves to response stream wrapper.
            return finalized.response;
          }
          activeStatus = finalized.status;
          activeHeaders = finalized.headers;
          activeRaw = finalized.rawText;
        } else {
          activeStatus = res.status;
          activeHeaders = res.headers;
          activeRaw = await res.text().catch(() => '');
        }

      } catch (e: any) {
        releaseOnce();
        accounting?.failed();
        if (e instanceof GatewayError) throw e;
        lastError = e;
        if (reqSignal.aborted) throw reqSignal.reason || e;
        acct.failures = (acct.failures || 0) + 1;
        persist();
        dropStickyAccount(affinity, acct.id);
        if (!sameRetried.has(acct.id)) {
          sameRetried.add(acct.id);
          retrySameId = acct.id;
          continue;
        }
        exclude.add(acct.id);
        continue;
      }

      let parsedErrUsage: unknown;
      try { parsedErrUsage = JSON.parse(activeRaw)?.usage; } catch { /* ignore */ }
      accounting?.failed(parsedErrUsage);

      let parsedErr = parseDeepaiErrorResponse(activeStatus, activeRaw, activeHeaders.get('content-type') || '');

      // HTML WAF response belongs to the exit route, not the account.
      if (parsedErr.isWafHtml) {
        releaseOnce();
        dropStickyAccount(affinity, acct.id);
        lastResponse = jsonErrorResponse(res.status, 'waf_blocked', parsedErr.message);
        if (currentRoute && providerSwitches(provider)) {
          const nextRoute = routeAfter(provider, currentRoute, triedRoutes);
          if (nextRoute) {
            triedRoutes.push(nextRoute.id);
            currentRoute = nextRoute;
            logEvent('warn', 'routes', `DeepAI upstream returned WAF/HTML via ${activeRouteName}; trying ${nextRoute.name}`, { route: nextRoute.id });
            retrySameId = acct.id;
            continue;
          }
        }
        exclude.add(acct.id);
        continue;
      }

      let action = classifyUpstreamError(parsedErr, activeRaw, endpointPath);
      if (action === 'shape_fallback') {
        if (clientKeyId) shapeMemory.mark(clientKeyId);
        const fallbackPayload = chatBodyFallback(outbound);
        if (fallbackPayload) {
          logEvent('info', 'requests', `DeepAI rejected body shape; retrying on ${acct.name} with desktop shape`, { model: model.id });
          const fbPrepared = await prepareRequest(fallbackPayload);
          try {
            const res2 = await deepaiFetch(deepaiModelUrl(endpointPath), {
              method: 'POST',
              headers: fbPrepared.headers,
              body: fbPrepared.serialized,
              signal: reqSignal,
            }, activeRouteId);
            if (res2.ok) {
              const finalized2 = await finalizeOkResponse(res2, acct, affinity, isResponses, model.upstreamId);
              if (finalized2.ok) {
                slotReleased = true;
                return finalized2.response;
              }
              activeStatus = finalized2.status;
              activeHeaders = finalized2.headers;
              activeRaw = finalized2.rawText;
            } else {
              activeStatus = res2.status;
              activeHeaders = res2.headers;
              activeRaw = await res2.text().catch(() => '');
            }
            let usage2: unknown;
            try { usage2 = JSON.parse(activeRaw)?.usage; } catch { /* ignore */ }
            accounting?.failed(usage2);
            parsedErr = parseDeepaiErrorResponse(activeStatus, activeRaw, activeHeaders.get('content-type') || '');
            if (parsedErr.isWafHtml) {
              releaseOnce();
              dropStickyAccount(affinity, acct.id);
              lastResponse = jsonErrorResponse(activeStatus, 'waf_blocked', parsedErr.message);
              if (currentRoute && providerSwitches(provider)) {
                const nextRoute = routeAfter(provider, currentRoute, triedRoutes);
                if (nextRoute) {
                  triedRoutes.push(nextRoute.id);
                  currentRoute = nextRoute;
                  logEvent('warn', 'routes', `DeepAI upstream returned WAF/HTML via ${activeRouteName}; trying ${nextRoute.name}`, { route: nextRoute.id });
                  retrySameId = acct.id;
                  continue;
                }
              }
              exclude.add(acct.id);
              continue;
            }
            action = classifyUpstreamError(parsedErr, activeRaw, endpointPath);
            if (action === 'shape_fallback') action = 'return';
          } catch (e2: any) {
            releaseOnce();
            accounting?.failed();
            if (e2 instanceof GatewayError) throw e2;
            lastError = e2;
            if (reqSignal.aborted) throw reqSignal.reason || e2;
            dropStickyAccount(affinity, acct.id);
            exclude.add(acct.id);
            continue;
          }
        }
      }

      releaseOnce();
      lastResponse = new Response(activeRaw, {
        status: activeStatus,
        headers: {
          'content-type': activeHeaders.get('content-type') || 'application/json',
          ...(activeHeaders.get('retry-after') ? { 'retry-after': activeHeaders.get('retry-after')! } : {}),
        },
      });

      if (action === 'retry_other' && sameAccountRetryable(parsedErr.status) && !sameRetried.has(acct.id)) {
        sameRetried.add(acct.id);
        recordAccountFailure(acct, parsedErr.status, activeRaw, parsedErr);
        retrySameId = acct.id;
        continue;
      }

      if (action === 'block_and_retry') {
        dropStickyAccount(affinity, acct.id);
        acct.status = 'blocked';
        acct.lastError = parsedErr.message;
        acct.lastErrAt = Date.now();
        persist();
        exclude.add(acct.id);
        continue;
      }
      if (action === 'block_and_return') {
        dropStickyAccount(affinity, acct.id);
        acct.status = 'blocked';
        acct.lastError = parsedErr.message;
        acct.lastErrAt = Date.now();
        persist();
        return lastResponse;
      }
      if (action === 'return' || action === 'shape_fallback') {
        return lastResponse;
      }
      if (action === 'probe_lane') {
        if (!laneProbed) {
          laneProbed = true;
          const before = deepaiLane();
          const detected = await detectLane(acct, activeRouteId, reqSignal);
          if (detected.lane && detected.lane !== before) {
            logEvent('info', 'providers', `DeepAI updated lane ${before} -> ${detected.lane}`, { lane: detected.lane });
            retrySameId = acct.id;
            continue;
          }
        }
        return lastResponse;
      }
      if (action === 'quota_exhausted') {
        try {
          const parsedBody = JSON.parse(activeRaw);
          captureCheckInFromPayload(acct, parsedBody, undefined, Date.now());
        } catch { /* ignore */ }
        const refreshMs = parseRefreshAt(parsedErr.refreshAt);
        acct.quotaUntil = refreshMs > Date.now() ? refreshMs : Date.now() + THEOS_FALLBACK_QUOTA_LOCK_MS;
        dropStickyAccount(affinity, acct.id);
        persist();
        exclude.add(acct.id);
        continue;
      }
      if (action === 'wait_capacity') {
        if (hasFreeAccountSlot(group, requireQuota, new Set([...exclude, acct.id]))) {
          exclude.add(acct.id);
          continue;
        }
        if (!waitedBusy.has(acct.id)) {
          waitedBusy.add(acct.id);
          const waitMs = parseRetryAfterMs(activeHeaders, 2000);
          await sleepAbortable(waitMs, reqSignal);
          retrySameId = acct.id;
          continue;
        }
        exclude.add(acct.id);
        continue;
      }

      recordAccountFailure(acct, parsedErr.status, activeRaw, parsedErr);
      dropStickyAccount(affinity, acct.id);
      exclude.add(acct.id);
    } finally {
      releaseOnce();
    }
  }

  if (lastResponse) return lastResponse;
  if (lastError) return jsonErrorResponse(502, 'upstream_error', redactError(lastError.message, 300));
  const noAcct = noAccountError(group, requireQuota);
  return jsonErrorResponse(noAcct.status, noAcct.type || 'models_unavailable', noAcct.message);
}

// ---- Extension endpoints (/v1/audio/transcriptions, /v1/deepai/*) ----

async function readRawBody(req: IncomingMessage, limitBytes: number): Promise<Buffer> {
  let size = 0;
  const chunks: Buffer[] = [];
  for await (const c of req) {
    size += c.length;
    if (size > limitBytes) {
      throw new GatewayError(`Request exceeds ${Math.round(limitBytes / (1024 * 1024))} MiB`, 413, 'request_too_large');
    }
    chunks.push(Buffer.from(c));
  }
  return Buffer.concat(chunks);
}

function sendJson(res: ServerResponse, status: number, data: unknown) {
  res.writeHead(status, { 'content-type': 'application/json; charset=utf-8', 'cache-control': 'no-store' });
  res.end(JSON.stringify(data));
}

function requireEnabledDeepai(group = ''): Provider {
  if (!settings.enabled) throw new GatewayError('Gateway is paused. Resume it in Polygate.', 503, 'gateway_paused');
  const p = deepaiProvider();
  if (!p || !p.enabled) throw new GatewayError('DeepAI Code provider is disabled. Enable it in Providers.', 503, 'provider_unavailable');
  if (!deepaiAccounts().some(a => a.enabled)) throw noAccountError(group, false);
  return p;
}

function extractPartContentType(raw: Buffer, boundaryHeader: string): string {
  const m = /boundary=(?:"([^"]+)"|([^;\s]+))/i.exec(boundaryHeader);
  if (!m) return '';
  const boundary = `--${m[1] || m[2]}`;
  const text = raw.toString('latin1');
  for (const part of text.split(boundary)) {
    const hdrEnd = part.indexOf('\r\n\r\n');
    const hdr = hdrEnd >= 0 ? part.slice(0, hdrEnd) : part;
    if (/name="file"/i.test(hdr)) {
      const ct = /^content-type:\s*([^\r\n]+)/im.exec(hdr);
      if (ct) return ct[1].trim();
    }
  }
  return '';
}

function buildVoiceRecordingMultipart(filename: string, mime: string, bytes: Uint8Array): { body: ArrayBuffer; contentType: string } {
  const boundary = `----PolygateDeepAI${Date.now().toString(36)}${Math.random().toString(36).slice(2, 10)}`;
  const safeName = filename.replace(/[\\"\r\n]/g, '_');
  const safeMime = mime.replace(/[\r\n]/g, '');
  const head = Buffer.from(
    `--${boundary}\r\nContent-Disposition: form-data; name="voiceRecording"; filename="${safeName}"\r\nContent-Type: ${safeMime}\r\n\r\n`,
    'utf8',
  );
  const tail = Buffer.from(`\r\n--${boundary}--\r\n`, 'utf8');
  const joined = Buffer.concat([head, Buffer.from(bytes), tail]);
  return {
    body: joined.buffer.slice(joined.byteOffset, joined.byteOffset + joined.byteLength),
    contentType: `multipart/form-data; boundary=${boundary}`,
  };
}

export async function handleDeepaiTranscribe(req: IncomingMessage, res: ServerResponse) {
  const p = requireEnabledDeepai();
  const ctype = String(req.headers['content-type'] || '');
  if (!ctype.toLowerCase().includes('multipart/form-data')) {
    throw new GatewayError('multipart/form-data request required', 400, 'invalid_request_error');
  }
  const raw = await readRawBody(req, 10 * 1024 * 1024);
  let form: FormData;
  try {
    form = await new Response(new Uint8Array(raw), { headers: { 'content-type': ctype } }).formData();
  } catch {
    throw new GatewayError('Invalid multipart form data', 400, 'invalid_request_error');
  }
  const fileEntry = form.get('file');
  if (!(fileEntry instanceof Blob)) {
    throw new GatewayError('Missing audio "file" field in multipart body', 400, 'invalid_request_error');
  }
  if (fileEntry.size === 0) {
    throw new GatewayError('Audio file is empty', 400, 'invalid_request_error');
  }
  if (fileEntry.size > 8 * 1024 * 1024) {
    throw new GatewayError('Audio file exceeds 8 MB maximum', 413, 'request_too_large');
  }

  const headerMime = extractPartContentType(raw, ctype);
  const plainMime = (headerMime || fileEntry.type || 'audio/webm').split(';')[0].trim() || 'audio/webm';
  const filename = (fileEntry as File).name || 'rec.webm';
  const bytes = new Uint8Array(await fileEntry.arrayBuffer());
  const responseFormat = String(form.get('response_format') || 'json').trim().toLowerCase();

  const exclude = new Set<string>();
  const route = deepaiRouteId();
  let lastErr: Error | undefined;

  for (let i = 0; i < Math.max(1, Math.min(3, deepaiAccounts().length)); i++) {
    const pick = pickDeepaiAccount({ exclude });
    const acct = pick.account;
    if (!acct) break;
    exclude.add(acct.id);

    const packed = buildVoiceRecordingMultipart(filename, plainMime, bytes);

    let upRes: Response;
    try {
      upRes = await deepaiFetch(`${deepaiOrigin()}/speech_to_text`, {
        method: 'POST',
        headers: { 'api-key': acct.apiKey, 'content-type': packed.contentType },
        body: packed.body,
        signal: cancellable(deepaiState().requestTimeoutMs || 60_000),
      }, route);
    } catch (e: any) {
      lastErr = e;
      acct.failures = (acct.failures || 0) + 1;
      persist();
      continue;
    }

    const upText = await upRes.text().catch(() => '');
    if (!upRes.ok) {
      const parsedErr = parseDeepaiErrorResponse(upRes.status, upText, upRes.headers.get('content-type') || '');
      lastErr = new GatewayError(`Speech-to-text failed (HTTP ${upRes.status}): ${parsedErr.message}`, upRes.status >= 400 && upRes.status < 500 ? upRes.status : 502);
      if (upRes.status >= 500 || upRes.status === 429 || upRes.status === 401 || upRes.status === 403) continue;
      throw lastErr;
    }

    let parsed: any;
    try { parsed = JSON.parse(upText); } catch {
      throw new GatewayError('DeepAI transcription response was not valid JSON', 502, 'upstream_error');
    }
    const text = String(parsed?.text || '').trim();
    if (!text) throw new GatewayError('Upstream returned no transcription text', 502, 'upstream_error');
    recordAccountSuccess(acct);
    if (responseFormat === 'text') {
      res.writeHead(200, { 'content-type': 'text/plain; charset=utf-8', 'cache-control': 'no-store' });
      res.end(text);
      return;
    }
    return sendJson(res, 200, { text });
  }

  throw lastErr || noAccountError('', false);
}

async function handleDeepaiJsonExtension(req: IncomingMessage, res: ServerResponse, subPath: string) {
  const group = String(req.headers['x-deepai-group'] || '');
  const p = requireEnabledDeepai(group);
  const raw = await readRawBody(req, 8 * 1024 * 1024);
  try {
    const parsed = JSON.parse(raw.toString('utf8'));
    if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) throw new Error();
  } catch {
    throw new GatewayError('Request body must be a JSON object', 400, 'invalid_request_error');
  }

  const route = deepaiRouteId();
  const exclude = new Set<string>();
  let lastStatus = 502;
  let lastBody = '';

  for (let i = 0; i < Math.max(1, Math.min(3, deepaiAccounts().length)); i++) {
    const pick = pickDeepaiAccount({ exclude, group });
    const acct = pick.account;
    if (!acct) break;
    exclude.add(acct.id);

    const headers = buildDeepaiHeaders(acct);
    let upRes: Response;
    try {
      upRes = await deepaiFetch(deepaiModelUrl(subPath), {
        method: 'POST',
        headers,
        body: new Uint8Array(raw),
        signal: cancellable(deepaiState().requestTimeoutMs || 60_000),
      }, route);
    } catch (e: any) {
      lastStatus = 502;
      lastBody = JSON.stringify({ error: { type: 'upstream_error', message: redactError(e?.message || String(e), 200) } });
      continue;
    }

    const bodyText = await upRes.text().catch(() => '');
    if (upRes.ok) {
      recordAccountSuccess(acct);
      res.writeHead(upRes.status, {
        'content-type': upRes.headers.get('content-type') || 'application/json; charset=utf-8',
        'cache-control': 'no-store',
      });
      res.end(bodyText);
      return;
    }

    lastStatus = upRes.status;
    lastBody = bodyText;
    const err = parseDeepaiErrorResponse(upRes.status, bodyText, upRes.headers.get('content-type') || '');
    recordAccountFailure(acct, upRes.status, bodyText, err);
    if (upRes.status >= 500 || upRes.status === 429 || upRes.status === 401 || upRes.status === 403) continue;
    break;
  }

  res.writeHead(lastStatus, { 'content-type': 'application/json; charset=utf-8', 'cache-control': 'no-store' });
  let errJson = '';
  if (lastBody) {
    try {
      JSON.parse(lastBody);
      errJson = redactError(lastBody, 4096);
      JSON.parse(errJson);
    } catch {
      const parsed = parseDeepaiErrorResponse(lastStatus, lastBody, 'text/plain');
      errJson = JSON.stringify({ error: { type: 'upstream_error', message: redactError(parsed.message || 'DeepAI extension request failed', 500) } });
    }
  }
  res.end(errJson || JSON.stringify({ error: { type: 'upstream_error', message: 'DeepAI extension request failed' } }));
}

export const handleDeepaiWebSearch = (req: IncomingMessage, res: ServerResponse) =>
  handleDeepaiJsonExtension(req, res, '/web_search');

export const handleDeepaiFindService = (req: IncomingMessage, res: ServerResponse) =>
  handleDeepaiJsonExtension(req, res, '/find_service');

export async function handleDeepaiTheosExtension(req: IncomingMessage, res: ServerResponse, url: URL) {
  const group = (url.searchParams.get('group') || String(req.headers['x-deepai-group'] || '')).trim();
  const force = url.searchParams.get('force') === '1';
  const p = requireEnabledDeepai(group);
  const cacheKey = group || '*';
  const now = Date.now();
  const cached = theosCache.get(cacheKey);
  if (!force && cached && (now - cached.checkedAt) < THEOS_CACHE_TTL_MS) {
    return sendJson(res, 200, { ...cached.payload, cached: true });
  }

  const pick = pickDeepaiAccount({ group });
  const target = pick.account || deepaiAccounts().find(a => a.enabled && (!group || (a.group || 'default').toLowerCase() === group.toLowerCase()));
  if (!target) throw noAccountError(group, false);

  const route = deepaiRouteId();
  if (force || !target.theos || !target.theos.checkedAt || (now - target.theos.checkedAt) >= THEOS_CACHE_TTL_MS) {
    const probe = await probeAccountTheos(target, { routeId: route, strict: false, timeoutMs: 30_000 });
    if (!probe.ok && !target.theos) {
      throw new GatewayError(probe.error || 'Failed to query DeepAI Theos balance', probe.status || 502, 'upstream_error');
    }
  }

  const groupAccts = deepaiAccounts().filter(a => a.enabled && (!group || (a.group || 'default').toLowerCase() === group.toLowerCase()));
  const totalRemaining = groupAccts.reduce((sum, a) => sum + Math.max(0, Number(a.theos?.remaining ?? a.theos?.balance ?? 0) || 0), 0);
  const payload = {
    account: target.id,
    username: target.name,
    theos: target.theos,
    totalRemaining: Math.round(totalRemaining * 100) / 100,
    accounts: groupAccts.map(a => publicDeepaiAccount(a)),
    cached: false,
    checkedAt: Date.now(),
  };
  theosCache.set(cacheKey, { checkedAt: now, payload });
  return sendJson(res, 200, payload);
}

export async function handleDeepaiUsageExtension(req: IncomingMessage, res: ServerResponse, url: URL) {
  const group = (url.searchParams.get('group') || String(req.headers['x-deepai-group'] || '')).trim();
  const requestedAccount = (url.searchParams.get('account') || '').trim();
  const p = requireEnabledDeepai(group);
  const route = deepaiRouteId();

  const acct = requestedAccount
    ? deepaiAccounts().find(a => a.id === requestedAccount && a.enabled && (!group || (a.group || 'default').toLowerCase() === group.toLowerCase()))
    : pickDeepaiAccount({ group }).account || deepaiAccounts().find(a => a.enabled && (!group || (a.group || 'default').toLowerCase() === group.toLowerCase()));
  if (!acct) {
    throw requestedAccount
      ? new GatewayError(`DeepAI account "${requestedAccount}" not found or disabled`, 404, 'invalid_request_error')
      : noAccountError(group, false);
  }

  const usage = await fetchDeepaiUsageSummary(acct, route);
  recordAccountSuccess(acct);
  return sendJson(res, 200, {
    account: acct.id,
    username: acct.name,
    usage,
  });
}

export { DEEPAI_ID };
