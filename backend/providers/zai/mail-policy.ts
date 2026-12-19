import { createHash } from 'node:crypto';
import { transform, type ProviderBridge } from '../native-transform';

const DOMAIN_RE =
  /^(?=.{4,253}$)(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)+(?:[a-z]{2,63}|xn--[a-z0-9-]{1,59})$/;

function isPlainObject(v: unknown): v is Record<string, any> {
  return !!v && typeof v === 'object' && !Array.isArray(v);
}

function callMail(request: object, bridge?: ProviderBridge) {
  if (!bridge) return null;
  const invalid = () => Error('Invalid native Z.ai mail policy result.');
  return { result: transform(request, bridge, invalid), invalid };
}

export function normalizeDomainPolicy(raw: unknown, bridge?: ProviderBridge): string {
  const text = String(raw || '');
  const native = callMail({ op: 'normalize_domain', raw: text }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.domain !== 'string') {
      throw native.invalid();
    }
    return native.result.domain;
  }
  return text.trim().toLowerCase().replace(/^@+/, '');
}

export function validDomainPolicy(domain: string, bridge?: ProviderBridge): boolean {
  const native = callMail({ op: 'valid_domain', domain }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.valid !== 'boolean') {
      throw native.invalid();
    }
    return native.result.valid;
  }
  return DOMAIN_RE.test(domain);
}

export function normalizeInboxUrlPolicy(
  raw: string,
  bridge?: ProviderBridge,
): { ok: true; url: string } | { ok: false; error: string } {
  const native = callMail({ op: 'normalize_inbox_url', raw }, bridge);
  if (native) {
    const r = native.result;
    if (!isPlainObject(r) || typeof r.ok !== 'boolean') throw native.invalid();
    if (!r.ok) {
      if (typeof r.error !== 'string') throw native.invalid();
      return { ok: false, error: r.error };
    }
    if (typeof r.url !== 'string') throw native.invalid();
    return { ok: true, url: r.url };
  }
  const u = raw.trim().replace(/\/+$/, '');
  if (!u) return { ok: true, url: '' };
  let parsed: URL;
  try {
    parsed = new URL(u);
  } catch {
    return { ok: false, error: 'Invalid Worker inbox URL' };
  }
  if (!/^https?:$/.test(parsed.protocol) || parsed.search || parsed.hash || parsed.username || parsed.password) {
    return { ok: false, error: 'Use the exact production /inbox URL without query parameters' };
  }
  if (!['', '/', '/inbox', '/inbox/'].includes(parsed.pathname)) {
    return { ok: false, error: 'Use the exact production /inbox URL without query parameters' };
  }
  return { ok: true, url: `${parsed.origin}/inbox` };
}

export function isCustomInboxUrlPolicy(raw: string | undefined, bridge?: ProviderBridge): boolean {
  const text = raw || '';
  const native = callMail({ op: 'is_custom_inbox_url', raw: text }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.custom !== 'boolean') {
      throw native.invalid();
    }
    return native.result.custom;
  }
  const res = normalizeInboxUrlPolicy(text);
  return res.ok && !!res.url && !new URL(res.url).hostname.toLowerCase().endsWith('.workers.dev');
}

export type MailRuleSemantics = {
  enabled: boolean;
  actions: Array<{ type: string; value: any[] }>;
  matchers: Array<{ type: string; field: string; value: string }>;
};

export function ruleSemanticsPolicy(rule: any, bridge?: ProviderBridge): MailRuleSemantics {
  const native = callMail({ op: 'rule_semantics', rule: rule ?? null }, bridge);
  if (native) {
    const r = native.result;
    if (
      !isPlainObject(r) ||
      typeof r.enabled !== 'boolean' ||
      !Array.isArray(r.actions) ||
      !Array.isArray(r.matchers)
    ) {
      throw native.invalid();
    }
    return r as MailRuleSemantics;
  }
  return {
    enabled: Boolean(rule?.enabled),
    actions: Array.isArray(rule?.actions)
      ? rule.actions.map((a: any) => ({ type: String(a?.type || ''), value: Array.isArray(a?.value) ? a.value : [] }))
      : [],
    matchers: Array.isArray(rule?.matchers)
      ? rule.matchers.map((m: any) => ({ type: String(m?.type || ''), field: String(m?.field || ''), value: String(m?.value || '') }))
      : [],
  };
}

export function isDisposableRulePolicy(
  rule: any,
  expected: MailRuleSemantics,
  bridge?: ProviderBridge,
): boolean {
  const native = callMail({ op: 'is_disposable_rule', rule: rule ?? null, expected }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.disposable !== 'boolean') {
      throw native.invalid();
    }
    return native.result.disposable;
  }
  if (!rule || Object.keys(rule).length === 0) return true;
  const sem = ruleSemanticsPolicy(rule);
  if (JSON.stringify(sem) === JSON.stringify(expected)) return true;
  return (
    sem.enabled === false &&
    sem.actions.length === 1 &&
    sem.actions[0].type === 'drop' &&
    sem.actions[0].value.length === 0
  );
}

export function ruleFingerprintPolicy(
  zoneId: string,
  domain: string,
  worker: string,
  rule: any,
  bridge?: ProviderBridge,
): string {
  const native = callMail(
    { op: 'rule_fingerprint', zone_id: zoneId, domain, worker, rule: rule ?? null },
    bridge,
  );
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.fingerprint !== 'string') {
      throw native.invalid();
    }
    return native.result.fingerprint;
  }
  return createHash('sha256')
    .update(JSON.stringify([zoneId, domain, worker, rule || {}]))
    .digest('hex');
}
