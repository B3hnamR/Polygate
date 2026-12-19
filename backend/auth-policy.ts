import { transform, type ProviderBridge } from './providers/native-transform';

const LOOPBACK = /^(127\.0\.0\.1|localhost|\[?::1\]?)$/i;
const DASHBOARD_PATH = /^\/[A-Za-z0-9._~-]+(\/[A-Za-z0-9._~-]+)*\/?$/;
const bare = (h: string) => h.replace(/^\[|\]$/g, '').toLowerCase();

export type PasswordChangeError = 'env_managed' | 'rate_limited' | 'wrong_password' | 'too_short' | null;
const PASSWORD_ERRORS = new Set(['env_managed', 'rate_limited', 'wrong_password', 'too_short']);

function isPlainObject(v: unknown): v is Record<string, any> {
  return !!v && typeof v === 'object' && !Array.isArray(v);
}

function callAuth(request: object, bridge?: ProviderBridge) {
  if (!bridge) return null;
  const invalid = () => Error('Invalid native dashboard auth policy result.');
  return { result: transform(request, bridge, invalid), invalid };
}

export function dashboardPathPolicy(raw: string, bridge?: ProviderBridge): string {
  const native = callAuth({ op: 'dashboard_path', raw }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.path !== 'string') throw native.invalid();
    return native.result.path;
  }
  const trimmed = raw.trim();
  return DASHBOARD_PATH.test(trimmed) && !trimmed.split('/').some(p => p === '.' || p === '..')
    ? trimmed.replace(/\/$/, '')
    : '';
}

export function hostAllowedPolicy(
  input: {
    hostHeader: string;
    allowAnyHost: boolean;
    allowedHosts: string[];
    httpsActive: boolean;
    httpsDomain: string | null;
    httpsIp: string | null;
  },
  bridge?: ProviderBridge,
): boolean {
  const native = callAuth({ op: 'host_allowed', ...input }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.allowed !== 'boolean') throw native.invalid();
    return native.result.allowed;
  }
  const name = input.hostHeader.startsWith('[')
    ? input.hostHeader.slice(0, input.hostHeader.indexOf(']') + 1).toLowerCase()
    : input.hostHeader.replace(/:\d+$/, '').toLowerCase();
  if (input.allowAnyHost || LOOPBACK.test(name) || input.allowedHosts.some(h => bare(h) === bare(name))) {
    return true;
  }
  if (!input.httpsActive) return false;
  return [input.httpsDomain, input.httpsIp].some(h => Boolean(h) && bare(h as string) === bare(name));
}

export function clientIpPolicy(
  input: {
    trustProxy: boolean;
    proxyHops: number;
    forwardedFor: string;
    remoteAddress: string;
  },
  bridge?: ProviderBridge,
): string {
  const native = callAuth({ op: 'client_ip', ...input }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.ip !== 'string') throw native.invalid();
    return native.result.ip;
  }
  if (input.trustProxy && input.proxyHops > 0) {
    const chain = input.forwardedFor.split(',').map(x => x.trim()).filter(Boolean);
    const picked = chain.length >= input.proxyHops ? chain[chain.length - input.proxyHops] : '';
    if (picked) return picked;
  }
  return input.remoteAddress;
}

export function isHttpsPolicy(
  input: {
    socketEncrypted: boolean;
    cookieSecure: string;
    trustProxy: boolean;
    forwardedProto: string;
  },
  bridge?: ProviderBridge,
): boolean {
  const native = callAuth({ op: 'is_https', ...input }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.https !== 'boolean') throw native.invalid();
    return native.result.https;
  }
  if (input.socketEncrypted) return true;
  if (input.cookieSecure === '1') return true;
  if (input.cookieSecure === '0') return false;
  return input.trustProxy && input.forwardedProto.split(',')[0].trim() === 'https';
}

export function passwordChangePolicy(
  input: {
    envManaged: boolean;
    retryAfter: number;
    currentMatches: boolean;
    nextLen: number;
  },
  bridge?: ProviderBridge,
): { ok: boolean; error: PasswordChangeError } {
  const native = callAuth({ op: 'password_change', ...input }, bridge);
  if (native) {
    const r = native.result;
    if (
      !isPlainObject(r) ||
      typeof r.ok !== 'boolean' ||
      (r.error !== null && !PASSWORD_ERRORS.has(r.error))
    ) {
      throw native.invalid();
    }
    return r as { ok: boolean; error: PasswordChangeError };
  }
  if (input.envManaged) return { ok: false, error: 'env_managed' };
  if (input.retryAfter > 0) return { ok: false, error: 'rate_limited' };
  if (!input.currentMatches) return { ok: false, error: 'wrong_password' };
  if (input.nextLen < 12) return { ok: false, error: 'too_short' };
  return { ok: true, error: null };
}
