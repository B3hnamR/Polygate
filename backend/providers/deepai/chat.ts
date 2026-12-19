import { GatewayError } from '../../queue';
import { settings, persist, redactError, providerPayload } from '../../state';
import { logEvent } from '../../logbook';
import { routeForProvider, routeAfter, providerSwitches } from '../../transport';
import { THEOS_FALLBACK_QUOTA_LOCK_MS, ADMISSION_WAIT_MS, ADMISSION_POLL_MS, acquireAccountSlot, buildDeepaiHeaders, captureCheckInFromPayload, deepaiAccounts, deepaiFetch, deepaiLane, deepaiModelUrl, deepaiState, detectLane, dropStickyAccount, ensureCheckIn, getDeepaiModelMeta, hasFreeAccountSlot, modelRequiresQuota, noteDeepaiRelay, parseDeepaiErrorResponse, parseRefreshAt, pickDeepaiAccount, releaseAccountSlot } from './pool';
import { DEFAULT_CONTEXT_BODY_BYTES, chatBodyFallback, chatToResponsesPayload, compactChatBody, ensureSystemMessage } from './shape';
import { proofCallTag } from './proof';
import type { Model, Provider, Route } from '../../types';
import type { GenerationAccounting } from '../../providers';
import { deepaiRequestContext, shapeMemory } from './context';
import { finalizeOkResponse } from './stream';
import { sleepAbortable, parseRetryAfterMs, classifyUpstreamError, sameAccountRetryable, recordAccountFailure, noAccountError, jsonErrorResponse } from './errors';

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
    ? chatToResponsesPayload(body, model.upstreamId,providerPayload)
    : { ...body, model: model.upstreamId, stream: true };

  if (!isResponses && cfg.presetDesktopShape && clientKeyId && shapeMemory.needed(clientKeyId)) {
    const ensured = ensureSystemMessage(outbound);
    if (ensured.inserted) outbound = ensured.payload;
  }

  const limitBytes = cfg.contextBodyBytes ?? DEFAULT_CONTEXT_BODY_BYTES;
  if (!isResponses) {
    const fit = compactChatBody(outbound, limitBytes, providerPayload);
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
        await accounting?.before(reqPayload, inputEst, activeRouteName, acct.id);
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
