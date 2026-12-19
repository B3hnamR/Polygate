import { freebuffSender } from '../native-transport';
import { gzipSync } from 'node:zlib';
import { networkFetch } from '../../transport';
import { freebuffState } from './pool';
import { FREEBUFF_CATALOG_FETCH_HEADER } from './catalog';
import { clientEnvironmentHeader, FREEBUFF_CLIENT_ENV_HEADER } from './extras';
import { freebuffDeviceSigner } from './signing';
import { FREEBUFF_ACTING_USER_HEADER, FREEBUFF_SSE_GZIP_RECOVERY_HEADER, freebuffCliAttemptId, codebuffBaseOf, bearerHeaders } from './session-protocol';
import { generateClientSessionId } from './session-client';

const MIN_GZIP_REQUEST_BODY_BYTES = 1024;
const GZIP_REFUSED_COOLDOWN_MS = 10 * 60_000;
let gzipRefusedUntil = 0;

export function resetGzipRefusalForTests() {
  gzipRefusedUntil = 0;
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
    const sender = freebuffSender(url, 'bearerChat', headers, jsonBody, true);
    const gzBytes = sender ? undefined : new Uint8Array(gzipSync(plainBytes, { level: 6 }));
    const resp = await networkFetch(
      url,
      {
        method: 'POST',
        headers: { ...headers, 'content-encoding': 'gzip' },
        body: gzBytes,
        signal,
      },
      routeId,
      sender,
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
    freebuffSender(url, 'bearerChat', headers, jsonBody),
  );
}
