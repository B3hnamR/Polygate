import { transform, type ProviderBridge } from '../native-transform';

export const ERROR_STALE_MS = 10 * 60_000;
export const ZERO_QUOTA_STALE_MS = 15 * 60_000;

export type UpstreamAction =
  | 'block_and_retry'
  | 'block_and_return'
  | 'return'
  | 'probe_lane'
  | 'quota_exhausted'
  | 'wait_capacity'
  | 'shape_fallback'
  | 'retry_other';

export type NoAccountReason =
  | 'empty'
  | 'group_empty'
  | 'all_disabled'
  | 'all_blocked'
  | 'all_quota_exhausted'
  | 'no_paid_quota'
  | 'none_eligible';

export type NoAccountDecision = {
  reason: NoAccountReason;
  status: number;
  type: string;
};

const ACTIONS = new Set<UpstreamAction>([
  'block_and_retry',
  'block_and_return',
  'return',
  'probe_lane',
  'quota_exhausted',
  'wait_capacity',
  'shape_fallback',
  'retry_other',
]);

const REASONS = new Set<NoAccountReason>([
  'empty',
  'group_empty',
  'all_disabled',
  'all_blocked',
  'all_quota_exhausted',
  'no_paid_quota',
  'none_eligible',
]);

function isPlainObject(v: unknown): v is Record<string, any> {
  return !!v && typeof v === 'object' && !Array.isArray(v);
}

function callPolicy(request: object, bridge?: ProviderBridge) {
  if (!bridge) return null;
  const invalid = () => Error('Invalid native DeepAI policy result.');
  return { result: transform(request, bridge, invalid), invalid };
}

export function classifyUpstreamPolicy(
  input: {
    status: number;
    code: string;
    dailyQuota: boolean;
    desktopShape400: boolean;
    isChatCompletions: boolean;
  },
  bridge?: ProviderBridge,
): UpstreamAction {
  const status = Number.isInteger(input.status) && input.status >= 0 && input.status <= 65535 ? input.status : 0;
  const native = callPolicy({ op: 'classify_upstream', ...input, status }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || !ACTIONS.has(native.result.action)) throw native.invalid();
    return native.result.action;
  }
  if (input.code === 'email_unverified') return 'block_and_retry';
  if (input.code === 'social_login_required') return 'block_and_return';
  if (input.code === 'machine_required') return 'return';
  if (status === 426 || input.code === 'lane_version_unsupported') return 'probe_lane';
  if (input.code === 'theos_exhausted' || input.dailyQuota) return 'quota_exhausted';
  if (status === 409 && input.code === 'session_busy') return 'wait_capacity';
  if (input.isChatCompletions && input.desktopShape400) return 'shape_fallback';
  if (status === 401 || status === 403 || status === 429 || status >= 500) return 'retry_other';
  return 'return';
}

export function isTransientErrorPolicy(
  input: { status: number; code: string; dailyQuota: boolean },
  bridge?: ProviderBridge,
): boolean {
  const status = Number.isInteger(input.status) && input.status >= 0 && input.status <= 65535 ? input.status : 0;
  const native = callPolicy({ op: 'is_transient', ...input, status }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.transient !== 'boolean') throw native.invalid();
    return native.result.transient;
  }
  if (input.dailyQuota) return false;
  if (status === 408 || status === 425 || status === 429 || status >= 500) return true;
  if (status === 409 && input.code === 'session_busy') return true;
  if (input.code === 'check_in_refused') return true;
  return false;
}

export function sameAccountRetryablePolicy(status: number, bridge?: ProviderBridge): boolean {
  const code = Number.isInteger(status) && status >= 0 && status <= 65535 ? status : 0;
  const native = callPolicy({ op: 'same_account_retryable', status: code }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.retryable !== 'boolean') throw native.invalid();
    return native.result.retryable;
  }
  return code === 500 || code === 502 || code === 503 || code === 504;
}

export function retryAfterMsPolicy(
  seconds: number | null,
  fallbackMs: number,
  bridge?: ProviderBridge,
): number {
  const safeSec = seconds !== null && Number.isSafeInteger(seconds) ? seconds : null;
  const native = callPolicy({ op: 'retry_after_ms', seconds: safeSec, fallbackMs }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.ms !== 'number' || !Number.isFinite(native.result.ms)) {
      throw native.invalid();
    }
    return native.result.ms;
  }
  if (safeSec === null) return fallbackMs;
  return Math.max(1000, Math.min(30_000, safeSec * 1000));
}

export function accountReadyPolicy(
  input: {
    present: boolean;
    enabled: boolean;
    status: string;
    quotaUntil: number | null;
    lastErrAt: number | null;
    now: number;
  },
  bridge?: ProviderBridge,
): boolean {
  const native = callPolicy({ op: 'account_ready', ...input }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.ready !== 'boolean') throw native.invalid();
    return native.result.ready;
  }
  if (!input.present || !input.enabled || input.status === 'blocked') return false;
  if (input.quotaUntil && input.quotaUntil > input.now) return false;
  if (input.status !== 'error') return true;
  return !input.lastErrAt || input.now - input.lastErrAt >= ERROR_STALE_MS;
}

export function accountDegradedPolicy(
  input: {
    present: boolean;
    enabled: boolean;
    status: string;
    lastErrAt: number | null;
    now: number;
  },
  bridge?: ProviderBridge,
): boolean {
  const native = callPolicy({ op: 'account_degraded', ...input }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.degraded !== 'boolean') throw native.invalid();
    return native.result.degraded;
  }
  if (!input.present || !input.enabled || input.status !== 'error') return false;
  return Boolean(input.lastErrAt) && input.now - (input.lastErrAt || 0) < ERROR_STALE_MS;
}

export function hasQuotaPolicy(
  input: {
    present: boolean;
    theosEnabled: boolean;
    balance: number | null;
    refreshMs: number | null;
    checkedAt: number | null;
    now: number;
  },
  bridge?: ProviderBridge,
): boolean {
  const balance = input.balance !== null && Number.isFinite(input.balance) ? input.balance : null;
  const native = callPolicy({ op: 'has_quota', ...input, balance }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.hasQuota !== 'boolean') throw native.invalid();
    return native.result.hasQuota;
  }
  if (!input.present || !input.theosEnabled) return true;
  if (balance === null) return true;
  if (balance > 0) return true;
  if (balance < 0) {
    return !input.refreshMs || input.now >= input.refreshMs;
  }
  if (!input.checkedAt || input.checkedAt <= 0) return true;
  return input.now - input.checkedAt > ZERO_QUOTA_STALE_MS;
}

export function noAccountPolicy(
  input: {
    totalAccounts: number;
    inGroup: Array<{ enabled: boolean; blocked: boolean; quotaUntil: number | null }>;
    requireQuota: boolean;
    now: number;
  },
  bridge?: ProviderBridge,
): NoAccountDecision {
  const native = callPolicy({ op: 'no_account', ...input }, bridge);
  if (native) {
    const r = native.result;
    if (
      !isPlainObject(r) ||
      !REASONS.has(r.reason) ||
      !Number.isInteger(r.status) ||
      typeof r.type !== 'string'
    ) {
      throw native.invalid();
    }
    return r as NoAccountDecision;
  }
  if (!input.totalAccounts) return { reason: 'empty', status: 503, type: 'models_unavailable' };
  if (!input.inGroup.length) return { reason: 'group_empty', status: 503, type: 'models_unavailable' };
  if (input.inGroup.every(a => !a.enabled)) {
    return { reason: 'all_disabled', status: 503, type: 'models_unavailable' };
  }
  if (input.inGroup.every(a => !a.enabled || a.blocked)) {
    return { reason: 'all_blocked', status: 403, type: 'account_blocked' };
  }
  if (input.inGroup.every(a => !a.enabled || a.blocked || (a.quotaUntil && a.quotaUntil > input.now))) {
    return { reason: 'all_quota_exhausted', status: 429, type: 'insufficient_quota' };
  }
  if (input.requireQuota) return { reason: 'no_paid_quota', status: 429, type: 'insufficient_quota' };
  return { reason: 'none_eligible', status: 503, type: 'models_unavailable' };
}
