import { transform, type ProviderBridge } from '../native-transform';

const VALID_SOURCES = new Set(['psiphon', 'surfshark', 'routes', 'pool', 'warp', 'direct', 'pin']);

function isPlainObject(v: unknown): v is Record<string, any> {
  return !!v && typeof v === 'object' && !Array.isArray(v);
}

function callQwenGen(request: object, bridge?: ProviderBridge) {
  if (!bridge) return null;
  const invalid = () => Error('Invalid native QwenWork generator policy result.');
  return { result: transform(request, bridge, invalid), invalid };
}

export function normalizeQwenSourcesPolicy(
  source: string | undefined,
  sources: string[] | undefined,
  bridge?: ProviderBridge,
): { ok: true; sources: string[] } | { ok: false; error: string } {
  const native = callQwenGen(
    { op: 'normalize_sources', source: source ?? null, sources: sources ?? null },
    bridge,
  );
  if (native) {
    const r = native.result;
    if (!isPlainObject(r) || typeof r.ok !== 'boolean') throw native.invalid();
    if (!r.ok) {
      if (typeof r.error !== 'string') throw native.invalid();
      return { ok: false, error: r.error };
    }
    if (!Array.isArray(r.sources) || r.sources.some((s: unknown) => typeof s !== 'string')) {
      throw native.invalid();
    }
    return { ok: true, sources: r.sources as string[] };
  }
  const raw = sources?.length ? sources : source ? [source] : ['direct'];
  const unique = [...new Set(raw)];
  for (const s of unique) {
    if (!VALID_SOURCES.has(s)) return { ok: false, error: 'Unknown signup IP source.' };
  }
  return { ok: true, sources: unique };
}

export function qwenPageLooksRealPolicy(
  status: number,
  contentType: string,
  body: string,
  bridge?: ProviderBridge,
): boolean {
  const safeStatus = Number.isInteger(status) && status >= 0 && status <= 65535 ? status : 0;
  const native = callQwenGen(
    { op: 'page_looks_real', status: safeStatus, content_type: contentType, body },
    bridge,
  );
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.real !== 'boolean') {
      throw native.invalid();
    }
    return native.result.real;
  }
  return (
    safeStatus >= 200 &&
    safeStatus < 300 &&
    contentType.includes('html') &&
    body.length >= 1500 &&
    body.toLowerCase().includes('qwenwork')
  );
}

export type PlaywrightProxyConfig = { server: string; username?: string; password?: string };

export function parsePlaywrightProxyPolicy(
  raw: string,
  bridge?: ProviderBridge,
): { ok: true; proxy: PlaywrightProxyConfig | undefined } | { ok: false; error: string } {
  const native = callQwenGen({ op: 'playwright_proxy', raw }, bridge);
  if (native) {
    const r = native.result;
    if (!isPlainObject(r) || typeof r.ok !== 'boolean') throw native.invalid();
    if (!r.ok) {
      if (typeof r.error !== 'string') throw native.invalid();
      return { ok: false, error: r.error };
    }
    if (r.proxy === null) return { ok: true, proxy: undefined };
    if (!isPlainObject(r.proxy) || typeof r.proxy.server !== 'string') throw native.invalid();
    return { ok: true, proxy: r.proxy as PlaywrightProxyConfig };
  }
  if (!raw) return { ok: true, proxy: undefined };
  const u = URL.parse(raw);
  if (!u || !u.hostname || !u.port) {
    return { ok: false, error: 'Invalid proxy URL for the signup browser.' };
  }
  return {
    ok: true,
    proxy: {
      server: `${u.protocol}//${u.hostname}:${u.port}`,
      ...(u.username ? { username: decodeURIComponent(u.username) } : {}),
      ...(u.password ? { password: decodeURIComponent(u.password) } : {}),
    },
  };
}

export function trustedVerificationLinkPolicy(raw: string, bridge?: ProviderBridge): string {
  const native = callQwenGen({ op: 'trusted_verification_link', raw }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.url !== 'string') {
      throw native.invalid();
    }
    return native.result.url;
  }
  try {
    const u = new URL(raw);
    if (u.protocol === 'https:' && !u.username && !u.password && /(^|\.)qwenwork\.ai$/i.test(u.hostname)) {
      return u.toString();
    }
  } catch { /* malformed link */ }
  return '';
}
