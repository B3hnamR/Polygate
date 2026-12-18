import crypto from 'node:crypto';
import { cancellable } from '../../cancel';
import { GatewayError } from '../../queue';
import { networkFetch } from '../../transport';
import { freebuffState } from './pool';
import { FREEBUFF_CATALOG_FETCH_HEADER, FREEBUFF_CATALOG_PROTOCOL_HEADER, FREEBUFF_CATALOG_PROTOCOL_VERSION, FREEBUFF_CATALOG_STALE_ERROR, freebuffCatalogManager, isCatalogStaleError } from './catalog';
import { freebuffDeviceSigner, isFreebuffDeviceKeyUnknownError } from './signing';
import type { FreebuffAccount } from '../../types';
import { FREEBUFF_SESSION_PATH, FREEBUFF_SESSION_ADMISSION_PATH, FREEBUFF_SESSION_REUSE_PATH, FREEBUFF_SESSION_ATTEMPT_PATH, FREEBUFF_INSTANCE_HEADER, FREEBUFF_REUSE_INSTANCE_HEADER, FREEBUFF_MODEL_HEADER, FREEBUFF_WALLET_SPEND_LIMIT_HEADER, FREEBUFF_INCLUDE_UNUSED_RATE_LIMITS_HEADER, FREEBUFF_COMPACT_SESSION_HEADER, FREEBUFF_MULTI_SESSION_HEADER, FREEBUFF_HEARTBEAT_HEADER, FREEBUFF_TAKEOVER_INSTANCE_HEADER, FREEBUFF_SESSION_RENEWAL_HEADER, FREEBUFF_PURCHASE_CONTINUITY_HEADER, FREEBUFF_DESKTOP_ATTEMPT_HEADER, newFreebuffCliInstanceId, freebuffCliAttemptId, codebuffBaseOf, bearerHeaders } from './session-protocol';
import { fetchJson } from './web-client';

// ===========================================================================
// Bearer PAT Protocol Endpoints + CLI v0.2.39 Session Admission & Signing
// ===========================================================================

export function generateClientSessionId(): string {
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
