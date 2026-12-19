import { transform, type ProviderBridge } from '../native-transform';

export type QwenOptionsValues = {
  paceMs: number;
  rateSeconds: number;
  balanceMinutes: number;
  refreshMinutes: number;
  loginMinutes: number;
  effort: string;
  fallback: boolean;
};

export type QwenOptionsDecision = {
  ok: boolean;
  invalidKey: string | null;
  options: QwenOptionsValues | null;
};

export type QwenFailureDecision = {
  action: 'return' | 'retry_auth' | 'rotate';
  clearSession: boolean;
  nextFailures: number;
  cooldownUntil: number | null;
};

export type QwenHealth = {
  healthy: number;
  total: number;
  lowCredit: number;
  zeroCredit: number;
  reauth: number;
};

const VALID_ACTIONS = new Set<QwenFailureDecision['action']>(['return', 'retry_auth', 'rotate']);
const VALID_EFFORTS = new Set(['auto', 'low', 'medium', 'high', 'none']);
const BOUNDS = [
  ['paceMs', 100, 10_000],
  ['rateSeconds', 5, 3600],
  ['balanceMinutes', 1, 60],
  ['refreshMinutes', 0, 1440],
  ['loginMinutes', 1, 30],
] as const;

function isPlainObject(v: unknown): v is Record<string, any> {
  return !!v && typeof v === 'object' && !Array.isArray(v);
}

function callPolicy(request: object, bridge?: ProviderBridge) {
  if (!bridge) return null;
  const invalid = () => Error('Invalid native QwenWork policy result.');
  return { result: transform(request, bridge, invalid), invalid };
}

export function validateQwenOptionsPolicy(input: any, bridge?: ProviderBridge): QwenOptionsDecision {
  const payload = {
    op: 'validate_options',
    paceMs: input?.paceMs ?? null,
    rateSeconds: input?.rateSeconds ?? null,
    balanceMinutes: input?.balanceMinutes ?? null,
    refreshMinutes: input?.refreshMinutes ?? null,
    loginMinutes: input?.loginMinutes ?? null,
    effort: input?.effort ?? null,
    fallback: input?.fallback ?? null,
  };
  const native = callPolicy(payload, bridge);
  if (native) {
    const r = native.result;
    if (
      !isPlainObject(r) ||
      typeof r.ok !== 'boolean' ||
      (r.invalidKey !== null && typeof r.invalidKey !== 'string') ||
      (r.ok && !isPlainObject(r.options)) ||
      (!r.ok && r.options !== null)
    ) {
      throw native.invalid();
    }
    return r as QwenOptionsDecision;
  }
  for (const [key, min, max] of BOUNDS) {
    const val = payload[key];
    if (!Number.isInteger(val) || val < min || val > max) {
      return { ok: false, invalidKey: key, options: null };
    }
  }
  if (!VALID_EFFORTS.has(payload.effort)) {
    return { ok: false, invalidKey: 'effort', options: null };
  }
  if (typeof payload.fallback !== 'boolean') {
    return { ok: false, invalidKey: 'fallback', options: null };
  }
  return {
    ok: true,
    invalidKey: null,
    options: {
      paceMs: payload.paceMs,
      rateSeconds: payload.rateSeconds,
      balanceMinutes: payload.balanceMinutes,
      refreshMinutes: payload.refreshMinutes,
      loginMinutes: payload.loginMinutes,
      effort: payload.effort,
      fallback: payload.fallback,
    },
  };
}

export function decideQwenFailure(
  input: {
    status: number;
    emptyBalance: boolean;
    hasRetried: boolean;
    hasNext: boolean;
    retryAfterSeconds: number;
    failures: number;
    rateSeconds: number;
    balanceMinutes: number;
    now: number;
  },
  bridge?: ProviderBridge,
): QwenFailureDecision {
  const status = Number.isInteger(input.status) && input.status >= 0 && input.status <= 65535 ? input.status : 0;
  const retryAfterSeconds = Number.isFinite(input.retryAfterSeconds) ? input.retryAfterSeconds : 0;
  const native = callPolicy({ op: 'http_failure', ...input, status, retryAfterSeconds }, bridge);
  if (native) {
    const r = native.result;
    if (
      !isPlainObject(r) ||
      !VALID_ACTIONS.has(r.action) ||
      typeof r.clearSession !== 'boolean' ||
      !Number.isInteger(r.nextFailures) ||
      r.nextFailures < 0 ||
      (r.cooldownUntil !== null && (typeof r.cooldownUntil !== 'number' || !Number.isFinite(r.cooldownUntil)))
    ) {
      throw native.invalid();
    }
    return r as QwenFailureDecision;
  }
  if (!input.emptyBalance && status !== 401 && status !== 429) {
    return { action: 'return', clearSession: false, nextFailures: input.failures, cooldownUntil: null };
  }
  if (status === 401) {
    return {
      action: !input.hasRetried ? 'retry_auth' : input.hasNext ? 'rotate' : 'return',
      clearSession: true,
      nextFailures: input.failures,
      cooldownUntil: null,
    };
  }
  const nextFailures = input.emptyBalance ? input.failures + 1 : input.failures;
  const exp = Math.min(20, Math.max(0, nextFailures - 1));
  const seconds = !input.emptyBalance
    ? Math.max(0, input.rateSeconds)
    : Math.min(3600, Math.max(0, input.balanceMinutes) * 60 * 2 ** exp);
  const cooldownUntil = input.now + 1000 * Math.max(seconds, retryAfterSeconds);
  return {
    action: input.hasNext ? 'rotate' : 'return',
    clearSession: false,
    nextFailures,
    cooldownUntil,
  };
}

export function computeQwenHealth(
  accounts: Array<{ usable: boolean; disabled: boolean; credits: number | null }>,
  bridge?: ProviderBridge,
): QwenHealth {
  const native = callPolicy({ op: 'health', accounts }, bridge);
  if (native) {
    const r = native.result;
    if (
      !isPlainObject(r) ||
      !Number.isInteger(r.healthy) ||
      r.total !== accounts.length ||
      !Number.isInteger(r.lowCredit) ||
      !Number.isInteger(r.zeroCredit) ||
      !Number.isInteger(r.reauth)
    ) {
      throw native.invalid();
    }
    return r as QwenHealth;
  }
  return {
    healthy: accounts.filter(a => a.usable).length,
    total: accounts.length,
    lowCredit: accounts.filter(a => a.credits !== null && a.credits > 0 && a.credits < 10).length,
    zeroCredit: accounts.filter(a => a.credits === 0).length,
    reauth: accounts.filter(a => a.disabled).length,
  };
}
