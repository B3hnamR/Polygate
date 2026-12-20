import { transform, type ProviderBridge } from '../native-transform';

const SEMVER_RE = /^\d+\.\d+\.\d+$/;
const TITLE_VER_RE = /<title>v?(\d+\.\d+\.\d+)<\/title>/gi;
const VER_FLOOR_RE = /(\d+\.\d+\.\d+)\s+or newer/i;
const TRUSTED_CATALOG_RE = /^https:\/\/([a-z0-9-]+\.)*opencode\.ai(\/|$)/i;

function isPlainObject(v: unknown): v is Record<string, any> {
  return !!v && typeof v === 'object' && !Array.isArray(v);
}

function callIdentity(request: object, bridge?: ProviderBridge) {
  if (!bridge) return null;
  const invalid = () => Error('Invalid native OpenCode identity policy result.');
  return { result: transform(request, bridge, invalid), invalid };
}

export function stableStringifyPolicy(val: any, bridge?: ProviderBridge): string {
  const native = callIdentity({ op: 'stable_stringify', value: val ?? null }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.text !== 'string') {
      throw native.invalid();
    }
    return native.result.text;
  }
  const ser = (v: any): string => {
    if (!v || typeof v !== 'object') return JSON.stringify(v);
    if (Array.isArray(v)) return '[' + v.map(ser).join(',') + ']';
    const keys = Object.keys(v).sort();
    return '{' + keys.map(k => JSON.stringify(k) + ':' + ser(v[k])).join(',') + '}';
  };
  return ser(val);
}

export function sortVersionsPolicy(list: any[], bridge?: ProviderBridge): string[] {
  const native = callIdentity({ op: 'sort_versions', list }, bridge);
  if (native) {
    if (
      !isPlainObject(native.result) ||
      !Array.isArray(native.result.versions) ||
      native.result.versions.some((v: unknown) => typeof v !== 'string')
    ) {
      throw native.invalid();
    }
    return native.result.versions as string[];
  }
  const seen = new Set<string>();
  return list
    .filter((v): v is string => typeof v === 'string' && SEMVER_RE.test(v))
    .filter(v => (seen.has(v) ? false : (seen.add(v), true)))
    .sort((a, b) => {
      const [a1, a2, a3] = a.split('.').map(Number);
      const [b1, b2, b3] = b.split('.').map(Number);
      return b1 - a1 || b2 - a2 || b3 - a3;
    });
}

export function parseVersionsPolicy(text: string, bridge?: ProviderBridge): string[] {
  const native = callIdentity({ op: 'parse_versions', text }, bridge);
  if (native) {
    if (
      !isPlainObject(native.result) ||
      !Array.isArray(native.result.versions) ||
      native.result.versions.some((v: unknown) => typeof v !== 'string')
    ) {
      throw native.invalid();
    }
    return native.result.versions as string[];
  }
  const found: string[] = [];
  const re = new RegExp(TITLE_VER_RE.source, 'gi');
  let m: RegExpExecArray | null;
  while ((m = re.exec(text)) !== null) found.push(m[1]);
  return sortVersionsPolicy(found);
}

export function selectVersionPolicy(
  versions: string[],
  pinnedMajor: string | undefined,
  bridge?: ProviderBridge,
): string | null {
  const native = callIdentity(
    { op: 'select_version', versions, pinned_major: pinnedMajor ?? null },
    bridge,
  );
  if (native) {
    if (
      !isPlainObject(native.result) ||
      (native.result.version !== null && typeof native.result.version !== 'string')
    ) {
      throw native.invalid();
    }
    return native.result.version;
  }
  if (!versions.length) return null;
  if (pinnedMajor && /^\d+$/.test(pinnedMajor)) {
    return versions.find(v => v.split('.')[0] === pinnedMajor) || null;
  }
  return versions[0];
}

export function compareVersionsPolicy(a: string, b: string, bridge?: ProviderBridge): number {
  const native = callIdentity({ op: 'compare_versions', a, b }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.cmp !== 'number') {
      throw native.invalid();
    }
    return native.result.cmp;
  }
  const [a1, a2, a3] = a.split('.').map(Number);
  const [b1, b2, b3] = b.split('.').map(Number);
  if (a1 !== b1) return a1 - b1;
  if (a2 !== b2) return a2 - b2;
  return a3 - b3;
}

export function parseVersionFloorPolicy(message: string, bridge?: ProviderBridge): string | null {
  const native = callIdentity({ op: 'parse_version_floor', message }, bridge);
  if (native) {
    if (
      !isPlainObject(native.result) ||
      (native.result.version !== null && typeof native.result.version !== 'string')
    ) {
      throw native.invalid();
    }
    return native.result.version;
  }
  const m = message.match(VER_FLOOR_RE);
  return m ? m[1] : null;
}

export function isTrustedCatalogBaseUrlPolicy(url: string, bridge?: ProviderBridge): boolean {
  const native = callIdentity({ op: 'is_trusted_catalog_base_url', url }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.trusted !== 'boolean') {
      throw native.invalid();
    }
    return native.result.trusted;
  }
  return TRUSTED_CATALOG_RE.test(url);
}

export function isValidPricePolicy(value: unknown, bridge?: ProviderBridge): boolean {
  const native = callIdentity({ op: 'is_valid_price', value: value ?? null }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.valid !== 'boolean') {
      throw native.invalid();
    }
    return native.result.valid;
  }
  return (
    (typeof value === 'number' || typeof value === 'string') &&
    String(value).trim() !== '' &&
    Number.isFinite(Number(value)) &&
    Number(value) >= 0
  );
}

export function isIpAbuseRejectionPolicy(
  status: number,
  errMsg: string,
  bridge?: ProviderBridge,
): boolean {
  const safeStatus = Number.isInteger(status) && status >= 0 && status <= 65535 ? status : 0;
  const native = callIdentity({ op: 'is_ip_abuse_rejection', status: safeStatus, err_msg: errMsg }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.matched !== 'boolean') {
      throw native.invalid();
    }
    return native.result.matched;
  }
  if (safeStatus !== 403) return false;
  const m = errMsg.toLowerCase();
  return (
    m.includes('abusive traffic') ||
    m.includes('abuse traffic') ||
    m.includes('abuse of traffic')
  );
}
