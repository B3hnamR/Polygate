import { transform, type ProviderBridge } from '../native-transform';

const MAX_SAVED_CLEAN = 500;
const VALID_PROTOS = new Set(['http', 'socks4', 'socks4a', 'socks5']);
const OUTCOMES = new Set(['clean', 'non_proxy_error', 'dirty']);
const STATUS_LINE_RE = /^HTTP\/1\.[01]\s+(\d{3})/i;

function isPlainObject(v: unknown): v is Record<string, any> {
  return !!v && typeof v === 'object' && !Array.isArray(v);
}

function callProxy(request: object, bridge?: ProviderBridge) {
  if (!bridge) return null;
  const invalid = () => Error('Invalid native DeepAI proxy policy result.');
  return { result: transform(request, bridge, invalid), invalid };
}

export function isValidStoredProxyPolicy(raw: any, bridge?: ProviderBridge): boolean {
  const hasUrl = !!raw && typeof raw === 'object' && typeof raw.url === 'string';
  const hasProxy = !!raw && typeof raw === 'object' && typeof raw.proxy === 'string';
  const proto = !!raw && typeof raw === 'object' && typeof raw.proto === 'string' ? raw.proto : '';
  const hasHost = !!raw && typeof raw === 'object' && typeof raw.host === 'string';
  const rawPort = !!raw && typeof raw === 'object' ? Number(raw.port) : 0;
  const port = Number.isFinite(rawPort) ? rawPort : 0;
  const rawLat = !!raw && typeof raw === 'object' ? Number(raw.latencyMs ?? raw.latency_ms) : NaN;
  const latency = Number.isFinite(rawLat) ? rawLat : null;
  const native = callProxy(
    {
      op: 'is_valid_stored',
      has_url: hasUrl,
      has_proxy: hasProxy,
      proto,
      has_host: hasHost,
      port,
      latency,
    },
    bridge,
  );
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.valid !== 'boolean') {
      throw native.invalid();
    }
    return native.result.valid;
  }
  return (
    hasUrl &&
    hasProxy &&
    VALID_PROTOS.has(proto) &&
    hasHost &&
    port > 0 &&
    latency !== null &&
    latency >= 0
  );
}

export function sortCleanProxyIndicesPolicy(
  rows: { index: number; chat_ok: boolean; chat_latency_ms: number | null; latency_ms: number }[],
  bridge?: ProviderBridge,
): number[] {
  const safeRows = rows.map(r => ({
    index: r.index,
    chat_ok: r.chat_ok,
    chat_latency_ms:
      r.chat_latency_ms !== null && Number.isFinite(r.chat_latency_ms) ? r.chat_latency_ms : null,
    latency_ms: Number.isFinite(r.latency_ms) ? r.latency_ms : 0,
  }));
  const native = callProxy({ op: 'sort_clean', rows: safeRows }, bridge);
  if (native) {
    if (
      !isPlainObject(native.result) ||
      !Array.isArray(native.result.indices) ||
      native.result.indices.some((i: unknown) => !Number.isInteger(i))
    ) {
      throw native.invalid();
    }
    return native.result.indices as number[];
  }
  return [...safeRows]
    .sort((a, b) => {
      const ac = a.chat_ok ? 0 : 1;
      const bc = b.chat_ok ? 0 : 1;
      if (ac !== bc) return ac - bc;
      const al = a.chat_ok && a.chat_latency_ms ? a.chat_latency_ms : a.latency_ms;
      const bl = b.chat_ok && b.chat_latency_ms ? b.chat_latency_ms : b.latency_ms;
      return al - bl;
    })
    .slice(0, MAX_SAVED_CLEAN)
    .map(r => r.index);
}

export function isNonProxyErrorPolicy(
  status: number,
  looksHtml: boolean,
  bridge?: ProviderBridge,
): boolean {
  const safeStatus = Number.isInteger(status) && status >= 0 && status <= 65535 ? status : 0;
  const native = callProxy({ op: 'is_non_proxy_error', status: safeStatus, looks_html: looksHtml }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.matched !== 'boolean') {
      throw native.invalid();
    }
    return native.result.matched;
  }
  return (safeStatus === 400 || safeStatus === 404 || safeStatus === 429) && !looksHtml;
}

export function classifyCleanRoutePolicy(
  status: number,
  body: string,
  looksHtml: boolean,
  bridge?: ProviderBridge,
): { outcome: 'clean' | 'non_proxy_error' | 'dirty'; reason?: string } {
  const safeStatus = Number.isInteger(status) && status >= 0 && status <= 65535 ? status : 0;
  const native = callProxy(
    { op: 'classify_clean_route', status: safeStatus, body, looks_html: looksHtml },
    bridge,
  );
  if (native) {
    const r = native.result;
    if (
      !isPlainObject(r) ||
      !OUTCOMES.has(r.outcome) ||
      (r.reason !== null && typeof r.reason !== 'string')
    ) {
      throw native.invalid();
    }
    return r.reason === null ? { outcome: r.outcome } : { outcome: r.outcome, reason: r.reason };
  }
  if ((safeStatus === 400 || safeStatus === 404 || safeStatus === 429) && !looksHtml) {
    return { outcome: 'non_proxy_error', reason: `HTTP ${safeStatus}` };
  }
  if (safeStatus < 200 || safeStatus >= 300) {
    return { outcome: 'dirty', reason: looksHtml ? `WAF/HTML HTTP ${safeStatus}` : `HTTP ${safeStatus}` };
  }
  if (!body.trim() || looksHtml) return { outcome: 'dirty', reason: 'empty_or_html' };
  let parsed: any;
  try {
    parsed = JSON.parse(body);
  } catch {
    return { outcome: 'dirty', reason: 'invalid_json' };
  }
  if (!isPlainObject(parsed)) return { outcome: 'dirty', reason: 'invalid_json' };
  const code = String(parsed?.error?.code || parsed?.code || '').trim().toLowerCase();
  if (code === 'check_in_refused') return { outcome: 'dirty', reason: 'check_in_refused' };
  if (
    parsed.ok === true ||
    (parsed.enabled !== undefined && parsed.enabled !== null) ||
    isPlainObject(parsed.check_in)
  ) {
    return { outcome: 'clean' };
  }
  return { outcome: 'dirty', reason: 'unexpected_payload' };
}

export function parseHttpHeadPolicy(
  headText: string,
  bridge?: ProviderBridge,
): { status: number; contentType: string; chunked: boolean } {
  const native = callProxy({ op: 'parse_http_head', head_text: headText }, bridge);
  if (native) {
    const r = native.result;
    if (
      !isPlainObject(r) ||
      !Number.isInteger(r.status) ||
      typeof r.content_type !== 'string' ||
      typeof r.chunked !== 'boolean'
    ) {
      throw native.invalid();
    }
    return { status: r.status, contentType: r.content_type, chunked: r.chunked };
  }
  const m = STATUS_LINE_RE.exec(headText);
  const status = m ? Number(m[1]) : 0;
  let contentType = '';
  let chunked = false;
  for (const line of headText.split('\r\n').slice(1)) {
    const colon = line.indexOf(':');
    if (colon <= 0) continue;
    const key = line.slice(0, colon).trim().toLowerCase();
    const val = line.slice(colon + 1).trim();
    if (key === 'content-type') contentType = val;
    else if (key === 'transfer-encoding' && val.toLowerCase().includes('chunked')) chunked = true;
  }
  return { status, contentType, chunked };
}
