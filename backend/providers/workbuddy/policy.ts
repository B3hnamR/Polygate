import { transform, type ProviderBridge } from '../native-transform';

export type WorkbuddyFailureDecision = {
  clearExpiry: boolean;
  refreshAuth: boolean;
  disableAccount: boolean;
  rotate: boolean;
};

export type WorkbuddyHealth = {
  healthy: number;
  total: number;
  lowCredit: number;
  zeroCredit: number;
  reauth: number;
  cn: boolean;
  global: boolean;
};

export type WorkbuddyScheduleDecision = {
  ok: boolean;
  status: number;
  strategy: 'weighted' | 'round_robin' | 'sequential' | null;
};

const STRATEGIES = new Set(['weighted', 'round_robin', 'sequential']);

function isPlainObject(v: unknown): v is Record<string, any> {
  return !!v && typeof v === 'object' && !Array.isArray(v);
}

function callPolicy(request: object, bridge?: ProviderBridge) {
  if (!bridge) return null;
  const invalid = () => Error('Invalid native WorkBuddy policy result.');
  return { result: transform(request, bridge, invalid), invalid };
}

export function decideWorkbuddyFailure(
  input: {
    status: number;
    hasRefresh: boolean;
    retriedAuth: boolean;
    hasNext: boolean;
    aborted: boolean;
  },
  bridge?: ProviderBridge,
): WorkbuddyFailureDecision {
  const status = Number.isInteger(input.status) && input.status >= 0 && input.status <= 65535 ? input.status : 0;
  const native = callPolicy({ op: 'http_failure', ...input, status }, bridge);
  if (native) {
    const r = native.result;
    if (
      !isPlainObject(r) ||
      typeof r.clearExpiry !== 'boolean' ||
      typeof r.refreshAuth !== 'boolean' ||
      typeof r.disableAccount !== 'boolean' ||
      typeof r.rotate !== 'boolean'
    ) {
      throw native.invalid();
    }
    return r as WorkbuddyFailureDecision;
  }
  const clearExpiry = status === 401;
  const refreshAuth = status === 401 && !input.retriedAuth && input.hasRefresh;
  const disableAccount = status === 401 && !refreshAuth;
  const retryable = status === 401 || status === 402 || status === 429 || status >= 500;
  return {
    clearExpiry,
    refreshAuth,
    disableAccount,
    rotate: !refreshAuth && input.hasNext && !input.aborted && retryable,
  };
}

export function computeWorkbuddyHealth(
  accounts: Array<{ paused: boolean; disabled: boolean; credits: number | null }>,
  cn: boolean,
  global: boolean,
  bridge?: ProviderBridge,
): WorkbuddyHealth {
  const native = callPolicy({ op: 'health', accounts, cn, global }, bridge);
  if (native) {
    const r = native.result;
    if (
      !isPlainObject(r) ||
      !Number.isInteger(r.healthy) ||
      r.total !== accounts.length ||
      !Number.isInteger(r.lowCredit) ||
      !Number.isInteger(r.zeroCredit) ||
      !Number.isInteger(r.reauth) ||
      typeof r.cn !== 'boolean' ||
      typeof r.global !== 'boolean'
    ) {
      throw native.invalid();
    }
    return r as WorkbuddyHealth;
  }
  const ready = accounts.filter(a => !a.paused && !a.disabled);
  return {
    healthy: ready.length,
    total: accounts.length,
    lowCredit: ready.filter(a => a.credits !== null && a.credits > 0 && a.credits < 10).length,
    zeroCredit: ready.filter(a => a.credits === 0).length,
    reauth: accounts.filter(a => a.disabled).length,
    cn,
    global,
  };
}

export function computeWorkbuddyTokenExpiry(
  expiresIn: unknown,
  now: number,
  bridge?: ProviderBridge,
): number {
  const numeric =
    typeof expiresIn === 'number' || typeof expiresIn === 'string' ? Number(expiresIn) : NaN;
  const valid = Number.isFinite(numeric) ? numeric : null;
  const native = callPolicy({ op: 'token_expires', expiresIn: valid, now }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.expires !== 'number' || !Number.isFinite(native.result.expires)) {
      throw native.invalid();
    }
    return native.result.expires;
  }
  return now + (valid !== null && valid > 0 ? valid : 3600) * 1000;
}

export function validateWorkbuddySchedule(
  strategy: string,
  previous: string,
  current: string,
  bridge?: ProviderBridge,
): WorkbuddyScheduleDecision {
  const native = callPolicy({ op: 'save_schedule', strategy, previous, current }, bridge);
  if (native) {
    const r = native.result;
    if (
      !isPlainObject(r) ||
      typeof r.ok !== 'boolean' ||
      !Number.isInteger(r.status) ||
      (r.strategy !== null && !STRATEGIES.has(r.strategy))
    ) {
      throw native.invalid();
    }
    return r as WorkbuddyScheduleDecision;
  }
  if (!STRATEGIES.has(strategy)) return { ok: false, status: 400, strategy: null };
  if (previous !== current) return { ok: false, status: 409, strategy: null };
  return { ok: true, status: 200, strategy: strategy as WorkbuddyScheduleDecision['strategy'] };
}
