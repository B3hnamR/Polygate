import { GatewayError } from './queue';
import { networkFetch } from './transport';
import { selectedFetch } from './routing/selected-fetch';
import { auxHttpSender } from './providers/native-transport';
import type { TempMailLolSettings } from './types';

export const TEMPMAIL_LOL_BASE_URL = 'https://api.tempmail.lol/v3';
export const DEFAULT_TEMPMAIL_LOL_SETTINGS: TempMailLolSettings = {
  apiKey: '',
  domain: '',
  community: false,
};

export type TempMailLolEmail = {
  id?: string;
  from?: string;
  to?: string;
  subject?: string;
  body?: string;
  html?: string | null;
  date?: number;
};

let tempMailLolFetchOverride: typeof fetch | undefined;
export function setTempMailLolFetchForTests(fn?: typeof fetch): void {
  tempMailLolFetchOverride = fn;
}

/** Normalize TempMail.lol API v3 settings while preserving an existing API key unless cleared or replaced. */
export function normalizeTempMailLolSettings(
  raw?: Partial<TempMailLolSettings>,
  existing?: TempMailLolSettings
): TempMailLolSettings {
  const apiKeyInput = typeof raw?.apiKey === 'string' ? raw.apiKey.trim() : '';
  return {
    apiKey: apiKeyInput || String(existing?.apiKey || '').trim(),
    domain: raw?.domain === undefined ? String(existing?.domain || '').trim() : String(raw.domain || '').trim(),
    community: raw?.community === undefined ? Boolean(existing?.community) : Boolean(raw.community),
  };
}

/** Public view of TempMail.lol settings with the API key masked. */
export function publicTempMailLolSettings(raw?: Partial<TempMailLolSettings>): {
  apiKey: string;
  apiKeySet: boolean;
  domain: string;
  community: boolean;
} {
  const cfg = normalizeTempMailLolSettings(raw);
  return {
    apiKey: '',
    apiKeySet: Boolean(cfg.apiKey),
    domain: cfg.domain,
    community: cfg.community,
  };
}

/** Sanitize an inbox prefix for TempMail.lol v3 (`a-z`, `0-9`, `_`, `-`, max 32 chars). */
export function sanitizeTempMailLolPrefix(raw: string): string {
  return String(raw || '')
    .toLowerCase()
    .replace(/[^a-z0-9_-]+/g, '-')
    .replace(/^[-_]+|[-_]+$/g, '')
    .slice(0, 32);
}

function scrubSecret(text: string, secret?: string): string {
  if (!secret || secret.length < 4) return text;
  return text.split(secret).join('[redacted]');
}

async function parseV3Error(resp: Response, apiKey?: string): Promise<{ code: string; message: string }> {
  const raw = await resp.text().catch(() => '');
  try {
    const parsed = JSON.parse(raw);
    const code = typeof parsed?.error?.code === 'string' ? parsed.error.code : '';
    const message = typeof parsed?.error?.message === 'string'
      ? parsed.error.message
      : typeof parsed?.error === 'string'
        ? parsed.error
        : raw;
    return { code, message: scrubSecret(String(message || '').slice(0, 240), apiKey) };
  } catch {
    return { code: '', message: scrubSecret(raw.slice(0, 240), apiKey) };
  }
}

async function tempMailLolRequest<T>(
  path: string,
  opts: {
    method?: 'GET' | 'POST' | 'DELETE';
    apiKey?: string;
    body?: unknown;
    timeoutMs?: number;
    routeId?: string;
    fetchImpl?: typeof fetch;
    allowInsufficientScope?: boolean;
  } = {}
): Promise<{ data: T; insufficientScope?: boolean }> {
  const method = opts.method || 'GET';
  const url = `${TEMPMAIL_LOL_BASE_URL}${path}`;
  const hasBody = opts.body !== undefined;
  const headers: Record<string, string> = {
    accept: 'application/json',
    ...(opts.apiKey ? { authorization: `Bearer ${opts.apiKey}` } : {}),
    ...(hasBody ? { 'content-type': 'application/json' } : {}),
  };
  const bodyStr = hasBody ? JSON.stringify(opts.body) : undefined;
  const sender = auxHttpSender(url, 'tempMail', {
    method,
    headers,
    ...(bodyStr !== undefined ? { body: bodyStr } : {}),
  });
  const doFetch = opts.fetchImpl || tempMailLolFetchOverride;
  const buildInit = (): RequestInit => ({
    method,
    headers,
    ...(bodyStr !== undefined ? { body: bodyStr } : {}),
    signal: AbortSignal.timeout(opts.timeoutMs ?? 15_000),
  });

  let resp = doFetch ? await doFetch(url, buildInit()) : await selectedFetch(url, buildInit(), sender);
  if (resp.status === 429 && opts.routeId && !doFetch) {
    await resp.body?.cancel().catch(() => {});
    resp = await networkFetch(url, { ...buildInit(), polygateQuiet: true } as any, opts.routeId, sender);
  }

  if (resp.status === 429) {
    const retryAfter = resp.headers.get('retry-after');
    await resp.body?.cancel().catch(() => {});
    throw new GatewayError(
      retryAfter ? `TempMail.lol rate limit exceeded (Retry-After: ${retryAfter}s).` : 'TempMail.lol rate limit exceeded.',
      429
    );
  }
  if (!resp.ok) {
    const err = await parseV3Error(resp, opts.apiKey);
    if (opts.allowInsufficientScope && resp.status === 403 && err.code === 'insufficient_scope') {
      return { data: {} as T, insufficientScope: true };
    }
    const status = resp.status >= 500 ? 502 : resp.status;
    throw new GatewayError(`TempMail.lol HTTP ${resp.status}${err.message ? `: ${err.message}` : ''}`, status);
  }
  if (resp.status === 204) return { data: {} as T };
  const text = await resp.text().catch(() => '');
  if (!text) return { data: {} as T };
  try {
    return { data: JSON.parse(text) as T };
  } catch {
    throw new GatewayError('Invalid JSON response from TempMail.lol.', 502);
  }
}

/** Check TempMail.lol account tier & quota (`GET /v3/usage`). Gracefully handles scoped keys lacking `usage:read`. */
export async function tempMailLolUsage(apiKey: string, fetchImpl?: typeof fetch) {
  const cleanKey = String(apiKey || '').trim();
  if (!cleanKey) throw new GatewayError('Save a TempMail.lol API key first.', 400);
  const res = await tempMailLolRequest<Record<string, any>>('/usage', {
    apiKey: cleanKey,
    fetchImpl,
    timeoutMs: 12_000,
    allowInsufficientScope: true,
  });
  if (res.insufficientScope) {
    return { tier: 'scoped-key', limit: 0, used: 0, remaining: 0, inboxesActive: 0, scopedOnly: true };
  }
  const quota = res.data?.inbox_creation && typeof res.data.inbox_creation === 'object' ? res.data.inbox_creation : {};
  return {
    tier: String(res.data?.tier || 'free'),
    limit: Number(quota.limit || 0),
    used: Number(quota.used || 0),
    remaining: Number(quota.remaining || 0),
    inboxesActive: Number(res.data?.inboxes_active || 0),
    scopedOnly: false,
  };
}

/** Create a new disposable inbox via TempMail.lol API v3 (`POST /v3/inboxes`). */
export async function tempMailLolCreateInbox(
  cfg: Partial<TempMailLolSettings>,
  opts: { prefix?: string; routeId?: string; fetchImpl?: typeof fetch } = {}
): Promise<{ address: string; token: string; expiresAt: number }> {
  const clean = normalizeTempMailLolSettings(cfg);
  if (!clean.apiKey) {
    throw new GatewayError('Configure your TempMail.lol API key in QwenWork → Email setup first.', 409);
  }
  const body: Record<string, unknown> = {};
  const prefix = opts.prefix ? sanitizeTempMailLolPrefix(opts.prefix) : '';
  if (prefix) body.prefix = prefix;
  if (clean.domain) body.domain = clean.domain;
  if (clean.community) body.community = true;

  const { data } = await tempMailLolRequest<{ address?: unknown; token?: unknown; expires_at?: unknown }>('/inboxes', {
    method: 'POST',
    apiKey: clean.apiKey,
    body,
    routeId: opts.routeId,
    fetchImpl: opts.fetchImpl,
    timeoutMs: 15_000,
  });
  const address = typeof data?.address === 'string' ? data.address.trim() : '';
  const token = typeof data?.token === 'string' ? data.token.trim() : '';
  if (!address || !address.includes('@') || !token) {
    throw new GatewayError('TempMail.lol did not return an inbox address and token.', 502);
  }
  return {
    address,
    token,
    expiresAt: typeof data?.expires_at === 'number' ? data.expires_at : 0,
  };
}

/** Fetch emails received since `sinceMs` from a TempMail.lol v3 inbox (`GET /v3/inboxes/:token/emails`). */
export async function tempMailLolFetchEmails(
  token: string,
  opts: { sinceMs?: number; limit?: number; apiKey?: string; routeId?: string; fetchImpl?: typeof fetch } = {}
): Promise<{ emails: TempMailLolEmail[]; expired: boolean }> {
  const qs = new URLSearchParams();
  if (opts.sinceMs && opts.sinceMs > 0) qs.set('since', String(Math.floor(opts.sinceMs)));
  qs.set('limit', String(opts.limit ?? 20));
  const { data } = await tempMailLolRequest<{ emails?: unknown; expired?: unknown }>(
    `/inboxes/${encodeURIComponent(token)}/emails?${qs.toString()}`,
    { apiKey: opts.apiKey, routeId: opts.routeId, fetchImpl: opts.fetchImpl, timeoutMs: 12_000 }
  );
  return {
    emails: Array.isArray(data?.emails) ? (data.emails as TempMailLolEmail[]) : [],
    expired: data?.expired === true,
  };
}

/** Best-effort deletion of a TempMail.lol v3 inbox when signup ends or cancels. */
export async function tempMailLolDeleteInbox(
  token: string,
  opts: { apiKey?: string; routeId?: string; fetchImpl?: typeof fetch } = {}
): Promise<void> {
  if (!token) return;
  await tempMailLolRequest(`/inboxes/${encodeURIComponent(token)}`, {
    method: 'DELETE',
    apiKey: opts.apiKey,
    routeId: opts.routeId,
    fetchImpl: opts.fetchImpl,
    timeoutMs: 8_000,
  }).catch(() => {});
}

function decodeEntities(s: string): string {
  return s
    .replace(/&amp;/gi, '&')
    .replace(/&nbsp;/gi, ' ')
    .replace(/&#(\d+);/g, (_, n) => String.fromCharCode(Number(n)))
    .replace(/&#x([0-9a-f]+);/gi, (_, h) => String.fromCharCode(parseInt(h, 16)));
}

function messagePlainText(msg: TempMailLolEmail): string {
  const body = String(msg.body || '').trim();
  const rawHtml = String(msg.html || '');
  const strippedHtml = rawHtml
    ? rawHtml
        .replace(/<style[\s\S]*?<\/style>/gi, ' ')
        .replace(/<script[\s\S]*?<\/script>/gi, ' ')
        .replace(/<!--[\s\S]*?-->/g, ' ')
        .replace(/<[^>]+>/g, ' ')
    : '';
  return decodeEntities(`${msg.subject || ''} ${body} ${strippedHtml}`).replace(/\s+/g, ' ').trim();
}

/** Extract a 6-digit verification code from a TempMail.lol email. */
export function extractTempMailLolCode(msg: TempMailLolEmail): string | null {
  const text = messagePlainText(msg);
  if (!text) return null;
  const hinted = text.match(/(?:code|otp|verification|verify|passcode|pin|验证码)[\s\S]{0,80}?(?<!#|\d)(\d{6})(?!\d)/i);
  if (hinted) return hinted[1];
  const fallback = text.match(/(?:^|[^\d#])(\d{6})(?!\d)/);
  return fallback ? fallback[1] : null;
}

/** Extract a verification URL from a TempMail.lol email. */
export function extractTempMailLolLink(msg: TempMailLolEmail): string | null {
  const raw = `${msg.html || ''} ${msg.body || ''}`;
  const clean = decodeEntities(raw);
  const match = clean.match(/https?:\/\/[^\s"'<>]*verify[_-]email[^\s"'<>]*/i)
    || clean.match(/https?:\/\/[^\s"'<>]*(?:verify|confirm|activat|token=verify)[^\s"'<>]*/i);
  return match ? match[0].replace(/[)\].,;"']+$/, '') : null;
}

/** Poll a TempMail.lol v3 inbox once for the newest verification code or link. */
export async function pollTempMailLolVerification(
  token: string,
  opts: { sinceMs?: number; apiKey?: string; routeId?: string; fetchImpl?: typeof fetch } = {}
): Promise<{ code?: string; link?: string; from?: string; subject?: string } | null> {
  const minTs = opts.sinceMs ? Math.max(0, opts.sinceMs - 60_000) : 0;
  const res = await tempMailLolFetchEmails(token, {
    sinceMs: minTs,
    limit: 20,
    apiKey: opts.apiKey,
    routeId: opts.routeId,
    fetchImpl: opts.fetchImpl,
  });
  if (!res.emails.length) {
    if (res.expired) throw new GatewayError('TempMail.lol inbox expired before verification email arrived.', 410);
    return null;
  }
  const sorted = [...res.emails].sort((a, b) => Number(b.date || 0) - Number(a.date || 0));
  for (const msg of sorted) {
    const code = extractTempMailLolCode(msg);
    const link = extractTempMailLolLink(msg);
    if (code || link) {
      return {
        ...(code ? { code } : {}),
        ...(link ? { link } : {}),
        ...(msg.from ? { from: msg.from } : {}),
        ...(msg.subject ? { subject: msg.subject } : {}),
      };
    }
  }
  return null;
}
