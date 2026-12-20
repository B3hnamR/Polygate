import { GatewayError } from './queue';
import { networkFetch } from './transport';
import { selectedFetch } from './routing/selected-fetch';
import { auxHttpSender } from './providers/native-transport';
import type { TempTfProvider, TempTfSettings } from './types';

export const TEMPTF_BASE_URL = 'https://temp.tf/api';
export const TEMPTF_PROVIDERS: TempTfProvider[] = ['outlook', 'hotmail', 'gmail', 'high.edu.pl'];
export const DEFAULT_TEMPTF_SETTINGS: TempTfSettings = {
  providers: ['outlook', 'hotmail', 'gmail'],
  dot: true,
  plus: true,
};

const TEMPTF_UA = 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/143.0.0.0 Safari/537.36';
const VALID_PROVIDERS = new Set<string>(TEMPTF_PROVIDERS);

export type TempTfMessage = {
  id?: string;
  from?: string;
  subject?: string;
  date?: string;
  body?: string;
  bodyContentType?: string;
  attachments?: unknown[];
};

let tempTfFetchOverride: typeof fetch | undefined;
export function setTempTfFetchForTests(fn?: typeof fetch): void {
  tempTfFetchOverride = fn;
}

/** Normalize temp.tf settings with safe provider allowlist and defaults. */
export function normalizeTempTfSettings(raw?: Partial<TempTfSettings>): TempTfSettings {
  const providers: TempTfProvider[] = Array.isArray(raw?.providers)
    ? [...new Set(raw.providers.filter((p): p is TempTfProvider => typeof p === 'string' && VALID_PROVIDERS.has(p)))]
    : [];
  return {
    providers: providers.length ? providers : [...DEFAULT_TEMPTF_SETTINGS.providers],
    dot: raw?.dot === undefined ? DEFAULT_TEMPTF_SETTINGS.dot : Boolean(raw.dot),
    plus: raw?.plus === undefined ? DEFAULT_TEMPTF_SETTINGS.plus : Boolean(raw.plus),
  };
}

function queryParamsFor(opts?: Partial<TempTfSettings>): string {
  const cfg = normalizeTempTfSettings(opts);
  const qs = new URLSearchParams({
    dot: cfg.dot ? '1' : '0',
    plus: cfg.plus ? '1' : '0',
    providers: cfg.providers.join(','),
  });
  return qs.toString();
}

function tempTfHeaders(hasBody: boolean): Record<string, string> {
  return {
    'user-agent': TEMPTF_UA,
    origin: 'https://temp.tf',
    referer: 'https://temp.tf/',
    accept: 'application/json',
    ...(hasBody ? { 'content-type': 'application/json' } : {}),
  };
}

async function parseErrorDetail(resp: Response): Promise<string> {
  const text = await resp.text().catch(() => '');
  try {
    const parsed = JSON.parse(text);
    if (typeof parsed?.error === 'string' && parsed.error) return parsed.error;
  } catch { /* non-JSON error body */ }
  return text.slice(0, 200);
}

async function tempTfRequest<T>(
  path: string,
  opts: { method?: 'GET' | 'POST'; body?: unknown; timeoutMs?: number; routeId?: string; fetchImpl?: typeof fetch } = {}
): Promise<T> {
  const method = opts.method || 'GET';
  const url = `${TEMPTF_BASE_URL}${path}`;
  const hasBody = opts.body !== undefined;
  const headers = tempTfHeaders(hasBody);
  const bodyStr = hasBody ? JSON.stringify(opts.body) : undefined;
  const sender = auxHttpSender(url, 'tempMail', {
    method,
    headers,
    ...(bodyStr !== undefined ? { body: bodyStr } : {}),
  });
  const doFetch = opts.fetchImpl || tempTfFetchOverride;
  const buildInit = (): RequestInit => ({
    method,
    headers,
    ...(bodyStr !== undefined ? { body: bodyStr } : {}),
    signal: AbortSignal.timeout(opts.timeoutMs ?? 15_000),
  });

  let resp: Response;
  try {
    resp = doFetch ? await doFetch(url, buildInit()) : await selectedFetch(url, buildInit(), sender);
    // Retry once through the worker's PolyGate exit route on 429 so concurrent workers don't exhaust one IP's 60 req/min limit.
    if (resp.status === 429 && opts.routeId && !doFetch) {
      await resp.body?.cancel().catch(() => {});
      resp = await networkFetch(url, { ...buildInit(), polygateQuiet: true } as any, opts.routeId, sender);
    }
  } catch (e: any) {
    if (e instanceof GatewayError) throw e;
    throw new GatewayError(`temp.tf request failed: ${e?.message || e}`, 502);
  }

  if (resp.status === 429) {
    const retryAfter = resp.headers.get('retry-after');
    await resp.body?.cancel().catch(() => {});
    throw new GatewayError(
      retryAfter ? `temp.tf rate limit exceeded (Retry-After: ${retryAfter}s).` : 'temp.tf rate limit exceeded (60 req/min per IP).',
      429
    );
  }
  if (!resp.ok) {
    const detail = await parseErrorDetail(resp);
    throw new GatewayError(`temp.tf HTTP ${resp.status}${detail ? `: ${detail}` : ''}`, resp.status >= 500 ? 502 : resp.status);
  }
  const text = await resp.text().catch(() => '');
  try {
    return JSON.parse(text) as T;
  } catch {
    throw new GatewayError('temp.tf returned non-JSON response (service may be unavailable or rate-limited).', 502);
  }
}

/** Query temp.tf service statistics for selected providers and aliases. */
export async function tempTfStats(opts?: Partial<TempTfSettings>, fetchImpl?: typeof fetch) {
  const raw = await tempTfRequest<Record<string, any>>(`/stats?${queryParamsFor(opts)}`, { fetchImpl, timeoutMs: 12_000 });
  return {
    totalFormatted: String(raw?.totalFormatted || ''),
    totalReceived: Number(raw?.totalReceived || 0),
    accounts: (raw?.accounts && typeof raw.accounts === 'object' ? raw.accounts : {}) as Record<string, number>,
    raw,
  };
}

/** Allocate a fresh temporary email address from temp.tf. */
export async function tempTfNewEmail(opts?: Partial<TempTfSettings>, fetchImpl?: typeof fetch, routeId?: string): Promise<string> {
  const data = await tempTfRequest<{ email?: unknown }>(`/account?${queryParamsFor(opts)}`, {
    fetchImpl,
    routeId,
    timeoutMs: 15_000,
  });
  const email = typeof data?.email === 'string' ? data.email.trim() : '';
  if (!email || !email.includes('@')) throw new GatewayError('temp.tf did not return a valid email address.', 502);
  return email;
}

/** Snapshot or long-poll messages in a temp.tf inbox. */
export async function tempTfCheckInbox(
  email: string,
  opts: { wait?: boolean; timeoutMs?: number; routeId?: string; fetchImpl?: typeof fetch } = {}
): Promise<{ data: TempTfMessage[]; totalReceived: number | null }> {
  const res = await tempTfRequest<{ data?: unknown; totalReceived?: unknown }>('/check', {
    method: 'POST',
    body: { email, wait: opts.wait === true },
    timeoutMs: opts.timeoutMs ?? 12_000,
    routeId: opts.routeId,
    fetchImpl: opts.fetchImpl,
  });
  return {
    data: Array.isArray(res?.data) ? (res.data as TempTfMessage[]) : [],
    totalReceived: typeof res?.totalReceived === 'number' ? res.totalReceived : null,
  };
}

function decodeHtmlEntities(s: string): string {
  return s
    .replace(/&amp;/gi, '&')
    .replace(/&nbsp;/gi, ' ')
    .replace(/&#(\d+);/g, (_, n) => String.fromCharCode(Number(n)))
    .replace(/&#x([0-9a-f]+);/gi, (_, h) => String.fromCharCode(parseInt(h, 16)));
}

function messagePlainText(msg: TempTfMessage): string {
  const raw = String(msg.body || '');
  const isHtml = /html/i.test(String(msg.bodyContentType || '')) || /<[a-z][\s\S]*>/i.test(raw);
  const stripped = isHtml
    ? raw
        .replace(/<style[\s\S]*?<\/style>/gi, ' ')
        .replace(/<script[\s\S]*?<\/script>/gi, ' ')
        .replace(/<!--[\s\S]*?-->/g, ' ')
        .replace(/<[^>]+>/g, ' ')
    : raw;
  return decodeHtmlEntities(`${msg.subject || ''} ${stripped}`).replace(/\s+/g, ' ').trim();
}

/** Extract a 6-digit verification code from a temp.tf message (matching worker logic). */
export function extractTempTfCode(msg: TempTfMessage): string | null {
  const text = messagePlainText(msg);
  if (!text) return null;
  const hinted = text.match(/(?:code|otp|verification|verify|passcode|pin|验证码)[\s\S]{0,80}?(?<!#|\d)(\d{6})(?!\d)/i);
  if (hinted) return hinted[1];
  const fallback = text.match(/(?:^|[^\d#])(\d{6})(?!\d)/);
  return fallback ? fallback[1] : null;
}

/** Extract a verification URL from a temp.tf message body. */
export function extractTempTfLink(msg: TempTfMessage): string | null {
  const clean = decodeHtmlEntities(String(msg.body || ''));
  const match = clean.match(/https?:\/\/[^\s"'<>]*verify[_-]email[^\s"'<>]*/i)
    || clean.match(/https?:\/\/[^\s"'<>]*(?:verify|confirm|activat|token=verify)[^\s"'<>]*/i);
  return match ? match[0].replace(/[)\].,;"']+$/, '') : null;
}

/** Poll temp.tf once for the newest verification code or link received for `email`. */
export async function pollTempTfVerification(
  email: string,
  opts: { sinceMs?: number; routeId?: string; fetchImpl?: typeof fetch } = {}
): Promise<{ code?: string; link?: string; from?: string; subject?: string } | null> {
  const inbox = await tempTfCheckInbox(email, {
    wait: false,
    timeoutMs: 10_000,
    routeId: opts.routeId,
    fetchImpl: opts.fetchImpl,
  });
  if (!inbox.data.length) return null;
  const minTs = opts.sinceMs ? opts.sinceMs - 60_000 : 0;
  const sorted = [...inbox.data].sort((a, b) => (Date.parse(String(b.date || '')) || 0) - (Date.parse(String(a.date || '')) || 0));
  for (const msg of sorted) {
    const ts = Date.parse(String(msg.date || ''));
    if (minTs && Number.isFinite(ts) && ts < minTs) continue;
    const code = extractTempTfCode(msg);
    const link = extractTempTfLink(msg);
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
