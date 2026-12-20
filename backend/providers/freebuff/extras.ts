/**
 * Freebuff Auxiliary APIs, Timezone / Client Environment Headers, and Hosted Tools.
 * Ported from `common/src/util/freebucks-timezone.ts`, `cli/src/utils/client-environment.ts`,
 * `cli/src/utils/chat-title.ts`, `cli/src/utils/quick-status.ts`,
 * `packages/agent-runtime/src/llm-api/codebuff-web-api.ts`, and `cli/src/utils/sponsored-proposal-api.ts`.
 */
import { GatewayError } from '../../queue';
import { freebuffRouteId, freebuffState } from './pool';
import { redactError } from '../../state';
import { networkFetch } from '../../transport';
import { freebuffControlSender } from '../native-transport';

export const FREEBUCKS_TIMEZONE_HEADER = 'x-fb-timezone';
export const FREEBUFF_CLIENT_ENV_HEADER = 'x-freebuff-env';

const UTC_ZONES = new Set([
  'UTC', 'UCT', 'GMT', 'GMT0', 'Greenwich', 'Universal', 'Zulu',
  'Etc/UTC', 'Etc/UCT', 'Etc/GMT', 'Etc/GMT0', 'Etc/GMT+0', 'Etc/GMT-0',
  'Etc/Greenwich', 'Etc/Universal', 'Etc/Zulu',
]);

function isNonGeographicZone(zone: string): boolean {
  return UTC_ZONES.has(zone) || zone.startsWith('Etc/');
}

function isRemoteHostEnv(env: Record<string, string | undefined>): boolean {
  return Boolean(
    env.SSH_CONNECTION ||
      env.SSH_CLIENT ||
      env.SSH_TTY ||
      env.CODESPACES ||
      env.REMOTE_CONTAINERS ||
      env.GITPOD_WORKSPACE_ID ||
      env.container,
  );
}

/**
 * Resolves geographic device timezone for `x-fb-timezone`, omitting UTC, `Etc/*`,
 * and remote container/SSH defaults matching `common/src/util/freebucks-timezone.ts`.
 */
export function freebucksDeviceTimeZone(
  env: Record<string, string | undefined> = process.env,
  platform: string = process.platform,
): string | null {
  try {
    const resolved = Intl.DateTimeFormat('en').resolvedOptions().timeZone;
    if (!resolved || resolved === 'Etc/Unknown') return null;
    const normalized = new Intl.DateTimeFormat('en', { timeZone: resolved }).resolvedOptions().timeZone;
    if (!normalized) return null;
    if (isRemoteHostEnv(env) && isNonGeographicZone(normalized)) return null;
    if (platform === 'win32' && /^Etc\/GMT[+-]\d{1,2}$/.test(normalized)) return null;
    if (env.TZ && isUTCNonGeographicOverride(env.TZ, normalized)) return null;
    return isNonGeographicZone(normalized) ? null : normalized;
  } catch {
    return null;
  }
}

function isUTCNonGeographicOverride(tz: string, normalized: string): boolean {
  return isNonGeographicZone(normalized) && !UTC_ZONES.has(tz.trim());
}

export function freebucksTimeZoneHeaders(): Record<string, string> {
  const tz = freebucksDeviceTimeZone();
  return tz ? { [FREEBUCKS_TIMEZONE_HEADER]: tz } : {};
}

/**
 * Compact bucket-only `x-freebuff-env` descriptor (no raw paths, usernames, or env values).
 */
export function clientEnvironmentHeader(env: Record<string, string | undefined> = process.env): string {
  const ci = env.CI ? '1' : '0';
  const ssh = env.SSH_CONNECTION || env.SSH_CLIENT || env.SSH_TTY ? '1' : '0';
  const px = env.HTTPS_PROXY || env.https_proxy || env.HTTP_PROXY || env.http_proxy ? 'http' : 'none';
  const tp = env.WT_SESSION
    ? 'windows_terminal'
    : env.TERM_PROGRAM
      ? 'other'
      : 'none';
  return `v1;in=1;out=1;tp=${tp};term=1;ct=1;sz=120x40;ci=${ci};ssh=${ssh};l=1;p=shell;g=terminal;osc=0;tzo=0;px=${px};tls=1;ca=0`;
}

function extrasBaseUrl(): string {
  const raw = (freebuffState().baseUrl || 'https://www.codebuff.com').trim().replace(/\/+$/, '');
  return raw === 'https://codebuff.com' ? 'https://www.codebuff.com' : raw;
}

const RETRYABLE = new Set([408, 429, 500, 502, 503, 504]);

async function callCodebuffApi(opts: {
  token: string;
  method: 'GET' | 'POST';
  path: string;
  body?: unknown;
  routeId?: string;
  timeoutMs?: number;
  maxAttempts?: number;
  extraHeaders?: Record<string, string>;
}): Promise<any> {
  const routeId = freebuffRouteId(opts.routeId);
  const url = `${extrasBaseUrl()}${opts.path}`;
  const attempts = opts.maxAttempts ?? 1;
  let lastErr: any;

  for (let attempt = 1; attempt <= attempts; attempt++) {
    try {
      const reqHeaders: Record<string, string> = {
        authorization: `Bearer ${opts.token}`,
        'x-codebuff-api-key': opts.token,
        ...(opts.body !== undefined ? { 'content-type': 'application/json' } : {}),
        ...freebucksTimeZoneHeaders(),
        [FREEBUFF_CLIENT_ENV_HEADER]: clientEnvironmentHeader(),
        ...opts.extraHeaders,
      };
      const reqBody = opts.body !== undefined ? JSON.stringify(opts.body) : undefined;
      const resp = await networkFetch(
        url,
        {
          method: opts.method,
          headers: reqHeaders,
          ...(reqBody !== undefined ? { body: reqBody } : {}),
          signal: AbortSignal.timeout(opts.timeoutMs ?? 25_000),
        },
        routeId,
        freebuffControlSender(url, opts.method === 'GET' ? 'extrasGet' : 'extrasPost', reqHeaders, reqBody),
      );
      const raw = await resp.text().catch(() => '');
      let data: any = null;
      try {
        data = raw ? JSON.parse(raw) : null;
      } catch {}

      if (!resp.ok) {
        if (RETRYABLE.has(resp.status) && attempt < attempts) {
          await new Promise(r => setTimeout(r, 1000 * (1 << (attempt - 1))));
          continue;
        }
        const msg = data?.error?.message || data?.error || data?.message || raw.slice(0, 200) || `HTTP ${resp.status}`;
        throw new GatewayError(redactError(String(msg)), resp.status >= 400 ? resp.status : 502);
      }
      return data ?? { ok: true };
    } catch (e: any) {
      lastErr = e;
      if (e instanceof GatewayError || attempt >= attempts) break;
      await new Promise(r => setTimeout(r, 1000 * (1 << (attempt - 1))));
    }
  }
  throw lastErr instanceof Error ? lastErr : new GatewayError(redactError(String(lastErr)), 502);
}

export async function freebuffGetMe(token: string, routeId?: string) {
  return callCodebuffApi({
    token,
    method: 'GET',
    path: '/api/v1/me?fields=id,email,discord_id',
    routeId,
    timeoutMs: 12_000,
  });
}

export async function freebuffGetStreak(token: string, routeId?: string) {
  return callCodebuffApi({
    token,
    method: 'GET',
    path: '/api/v1/freebuff/streak',
    routeId,
    timeoutMs: 12_000,
  });
}

export async function freebuffCheckCloudTurns(token: string, routeId?: string) {
  return callCodebuffApi({
    token,
    method: 'POST',
    path: '/api/v1/freebuff/cloud-turns',
    body: {},
    routeId,
    timeoutMs: 12_000,
  });
}

export async function freebuffGenerateTitle(token: string, prompt: string, routeId?: string) {
  const clean = String(prompt || '').trim();
  if (!clean) throw new GatewayError('prompt is required', 400);
  return callCodebuffApi({
    token,
    method: 'POST',
    path: '/api/v1/freebuff/title',
    body: { prompt: clean.slice(0, 500), surface: 'cli' },
    routeId,
    timeoutMs: 25_000,
  });
}

export async function freebuffQuickStatus(
  token: string,
  params: { prompt: string; model?: string; previous?: string },
  routeId?: string,
) {
  const clean = String(params.prompt || '').trim();
  if (!clean) throw new GatewayError('prompt is required', 400);
  return callCodebuffApi({
    token,
    method: 'POST',
    path: '/api/v1/cloud/quick-status',
    body: {
      prompt: clean.slice(0, 500),
      model: params.model || 'deepseek/deepseek-v4-flash',
      ...(params.previous ? { previous: String(params.previous).slice(-500) } : {}),
    },
    routeId,
    timeoutMs: 8_000,
  });
}

export async function freebuffWebSearch(
  token: string,
  params: { query?: string; searchQueries?: string[]; objective?: string; live?: boolean; depth?: string },
  routeId?: string,
) {
  const query = String(params.query || '').trim();
  if (!query && (!Array.isArray(params.searchQueries) || params.searchQueries.length === 0)) {
    throw new GatewayError('query or searchQueries is required', 400);
  }
  return callCodebuffApi({
    token,
    method: 'POST',
    path: '/api/v1/web-search',
    body: {
      query: query || params.searchQueries?.[0] || '',
      ...(params.searchQueries ? { searchQueries: params.searchQueries } : {}),
      ...(params.objective ? { objective: params.objective } : {}),
      ...(typeof params.live === 'boolean' ? { live: params.live } : {}),
      ...(params.depth ? { depth: params.depth } : {}),
    },
    routeId,
    timeoutMs: 30_000,
    maxAttempts: 1, // never replay paid research POST
  });
}

export async function freebuffWebFetch(
  token: string,
  params: { url?: string; urls?: string[]; format?: string },
  routeId?: string,
) {
  const url = typeof params.url === 'string' ? params.url.trim() : '';
  const urls = Array.isArray(params.urls) ? params.urls.filter(u => typeof u === 'string' && u.trim()) : [];
  if (!url && urls.length === 0) {
    throw new GatewayError('url or urls is required', 400);
  }
  return callCodebuffApi({
    token,
    method: 'POST',
    path: '/api/v1/web-fetch',
    body: {
      ...(url ? { url } : {}),
      ...(urls.length ? { urls } : {}),
      ...(params.format ? { format: params.format } : {}),
    },
    routeId,
    timeoutMs: 30_000,
    maxAttempts: 1,
  });
}

export async function freebuffDocsSearch(
  token: string,
  params: { libraryTitle: string; topic?: string; tokens?: number },
  routeId?: string,
) {
  const libraryTitle = String(params.libraryTitle || '').trim();
  if (!libraryTitle) throw new GatewayError('libraryTitle is required', 400);
  return callCodebuffApi({
    token,
    method: 'POST',
    path: '/api/v1/docs-search',
    body: {
      libraryTitle,
      ...(params.topic ? { topic: params.topic } : {}),
      ...(typeof params.tokens === 'number' ? { tokens: params.tokens } : {}),
    },
    routeId,
    timeoutMs: 30_000,
    maxAttempts: 3,
  });
}

export async function freebuffGenerateImage(
  token: string,
  params: { prompt: string; aspectRatio?: string; imageUrl?: string },
  routeId?: string,
) {
  const prompt = String(params.prompt || '').trim();
  if (!prompt) throw new GatewayError('prompt is required', 400);
  const deadline = Date.now() + 90_000;
  let payload: Record<string, unknown> = {
    prompt,
    ...(params.aspectRatio ? { aspectRatio: params.aspectRatio } : {}),
    ...(params.imageUrl ? { imageUrl: params.imageUrl } : {}),
  };

  for (;;) {
    const res = await callCodebuffApi({
      token,
      method: 'POST',
      path: '/api/v1/generate-image',
      body: payload,
      routeId,
      timeoutMs: 30_000,
      maxAttempts: 1,
    });
    if (res && typeof res.url === 'string') return res;
    if (res && typeof res.jobId === 'string') {
      if (Date.now() >= deadline) {
        throw new GatewayError('Image generation timed out waiting on pending job', 504);
      }
      payload = { jobId: res.jobId };
      await new Promise(r => setTimeout(r, 1_500));
      continue;
    }
    return res;
  }
}

export async function freebuffGravityIndex(
  token: string,
  params: Record<string, any>,
  routeId?: string,
) {
  return callCodebuffApi({
    token,
    method: 'POST',
    path: '/api/v1/gravity-index',
    body: params,
    routeId,
    timeoutMs: 25_000,
    maxAttempts: 2,
  });
}

export async function freebuffFetchAdsPolicy(token: string, routeId?: string) {
  return callCodebuffApi({
    token,
    method: 'GET',
    path: '/api/v1/ads/policy',
    routeId,
    timeoutMs: 12_000,
  });
}

export async function freebuffFetchProposals(
  token: string,
  params: { workspace?: string; repo?: string },
  routeId?: string,
) {
  const qs = new URLSearchParams({ surface: 'cli' });
  if (params.workspace?.trim()) qs.set('workspace', params.workspace.trim());
  else if (params.repo?.trim()) qs.set('repo', params.repo.trim());
  else throw new GatewayError('workspace or repo parameter is required', 400);

  return callCodebuffApi({
    token,
    method: 'GET',
    path: `/api/v1/ads/proposal?${qs.toString()}`,
    routeId,
    timeoutMs: 15_000,
  });
}

export type FreebuffHostedToolName =
  | 'web-search'
  | 'web-fetch'
  | 'docs-search'
  | 'generate-image'
  | 'title'
  | 'quick-status'
  | 'streak'
  | 'cloud-turns'
  | 'me';

export async function dispatchFreebuffTool(
  token: string,
  tool: FreebuffHostedToolName | string,
  input: Record<string, any> = {},
  routeId?: string,
) {
  switch (tool) {
    case 'web-search':
      return freebuffWebSearch(token, input, routeId);
    case 'web-fetch':
      return freebuffWebFetch(token, input, routeId);
    case 'docs-search':
      return freebuffDocsSearch(token, input as any, routeId);
    case 'generate-image':
      return freebuffGenerateImage(token, input as any, routeId);
    case 'title':
      return freebuffGenerateTitle(token, String(input?.prompt || ''), routeId);
    case 'quick-status':
      return freebuffQuickStatus(token, input as any, routeId);
    case 'streak':
      return freebuffGetStreak(token, routeId);
    case 'cloud-turns':
      return freebuffCheckCloudTurns(token, routeId);
    case 'me':
      return freebuffGetMe(token, routeId);
    default:
      throw new GatewayError(`Unsupported Freebuff tool: ${tool}`, 400, 'invalid_request_error');
  }
}
