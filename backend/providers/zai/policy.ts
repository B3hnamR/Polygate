import { transform, type ProviderBridge } from '../native-transform';

export const WINDOW_GRACE_MS = 30_000;

export type ZaiPlanSnapshot = {
  status: string;
  startsAt: number | null;
  endsAt: number | null;
};

export type ZaiQuotaSnapshot = {
  startsAt: number | null;
  resetsAt: number | null;
  remaining: number | null;
  pendingStartsAt: number | null;
  pendingRemaining: number | null;
};

export type ZaiPoolStatus = 'ready' | 'cooling' | 'exhausted' | 'dead';

const QUOTA_CAP_CODES = new Set(['WINDOW_CLOSED', 'MODEL_CAPPED', '11113', '1005', 'http_402', '402']);
const VALID_STATES = new Set<ZaiPoolStatus>(['ready', 'cooling', 'exhausted', 'dead']);

function isPlainObject(v: unknown): v is Record<string, any> {
  return !!v && typeof v === 'object' && !Array.isArray(v);
}

function callPolicy(request: object, bridge?: ProviderBridge) {
  if (!bridge) return null;
  const invalid = () => Error('Invalid native Z.ai policy result.');
  return { result: transform(request, bridge, invalid), invalid };
}

function localPlanActive(plans: ZaiPlanSnapshot[], now: number): boolean {
  if (!plans.length) return true;
  return plans.some(
    p => p.status === 'active' && (!p.startsAt || p.startsAt <= now) && (!p.endsAt || p.endsAt > now),
  );
}

function localQuotaEligible(q: ZaiQuotaSnapshot, now: number): boolean {
  const starts = q.startsAt || 0;
  if (starts > now + WINDOW_GRACE_MS) return false;
  const pendingStart = q.pendingStartsAt || 0;
  return (
    (q.remaining || 0) > 0 ||
    (Boolean(q.resetsAt) && (q.resetsAt as number) <= now) ||
    (pendingStart > 0 && pendingStart <= now && (q.pendingRemaining || 0) > 0)
  );
}

export function isQuotaCapPolicy(code: string, bridge?: ProviderBridge): boolean {
  const native = callPolicy({ op: 'is_quota_cap', code }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.quotaCap !== 'boolean') throw native.invalid();
    return native.result.quotaCap;
  }
  return QUOTA_CAP_CODES.has(code);
}

export function isPlanActivePolicy(plans: ZaiPlanSnapshot[], now: number, bridge?: ProviderBridge): boolean {
  const native = callPolicy({ op: 'plan_active', plans, now }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.active !== 'boolean') throw native.invalid();
    return native.result.active;
  }
  return localPlanActive(plans, now);
}

export function isModelEligiblePolicy(
  plans: ZaiPlanSnapshot[],
  hasQuotas: boolean,
  quota: ZaiQuotaSnapshot | null,
  now: number,
  bridge?: ProviderBridge,
): boolean {
  const native = callPolicy({ op: 'model_eligible', plans, hasQuotas, quota, now }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.eligible !== 'boolean') throw native.invalid();
    return native.result.eligible;
  }
  if (!localPlanActive(plans, now)) return false;
  if (!hasQuotas) return true;
  if (!quota) return false;
  return localQuotaEligible(quota, now);
}

export function isModelCappedPolicy(
  blocked: boolean,
  exhaustedUntil: number | null,
  capReleaseAt: number | null,
  now: number,
  bridge?: ProviderBridge,
): boolean {
  const native = callPolicy({ op: 'model_capped', blocked, exhaustedUntil, capReleaseAt, now }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.capped !== 'boolean') throw native.invalid();
    return native.result.capped;
  }
  return blocked || Boolean(exhaustedUntil && exhaustedUntil > now) || Boolean(capReleaseAt && capReleaseAt > now);
}

export function isPlanLostPolicy(
  input: {
    deathReason: string;
    checkedAt: number | null;
    hasQuotaCheckError: boolean;
    planCount: number;
    quotaCount: number;
  },
  bridge?: ProviderBridge,
): boolean {
  const native = callPolicy({ op: 'plan_lost', ...input }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.planLost !== 'boolean') throw native.invalid();
    return native.result.planLost;
  }
  return (
    input.deathReason === 'plan_lost' ||
    (Boolean(input.checkedAt && input.checkedAt > 0) &&
      !input.hasQuotaCheckError &&
      input.planCount === 0 &&
      input.quotaCount === 0)
  );
}

export function isTrulyDeadPolicy(
  input: {
    suspended: boolean;
    hasNonExhaustedProblem: boolean;
    expiresAt: number | null;
    plans: ZaiPlanSnapshot[];
    planLost: boolean;
    now: number;
  },
  bridge?: ProviderBridge,
): boolean {
  const native = callPolicy({ op: 'truly_dead', ...input }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.dead !== 'boolean') throw native.invalid();
    return native.result.dead;
  }
  return (
    input.suspended ||
    input.hasNonExhaustedProblem ||
    Boolean(input.expiresAt && input.expiresAt <= input.now) ||
    (input.plans.length > 0 && !localPlanActive(input.plans, input.now)) ||
    input.planLost
  );
}

export function accountPoolStatePolicy(
  input: {
    suspended: boolean;
    enabled: boolean;
    problemKind: 'none' | 'exhausted' | 'other';
    expiresAt: number | null;
    plans: ZaiPlanSnapshot[];
    planLost: boolean;
    quotas: ZaiQuotaSnapshot[];
    cooldownUntil: number | null;
    suspendedUntil: number | null;
    now: number;
  },
  bridge?: ProviderBridge,
): ZaiPoolStatus {
  const native = callPolicy({ op: 'pool_state', ...input }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || !VALID_STATES.has(native.result.state)) throw native.invalid();
    return native.result.state;
  }
  if (input.suspended || !input.enabled) return 'dead';
  if (input.problemKind === 'exhausted') return 'exhausted';
  if (input.problemKind === 'other') return 'dead';
  if (input.expiresAt && input.expiresAt <= input.now) return 'dead';
  if (input.plans.length > 0 && !localPlanActive(input.plans, input.now)) return 'dead';
  if (input.planLost) return 'dead';
  if (input.quotas.length > 0) {
    const active = localPlanActive(input.plans, input.now);
    const anyUsable = input.quotas.some(
      q =>
        (active && localQuotaEligible(q, input.now)) ||
        (q.resetsAt || 0) > input.now ||
        (q.startsAt || 0) > input.now ||
        ((q.pendingStartsAt || 0) > input.now && (q.pendingRemaining || 0) > 0),
    );
    if (!anyUsable) return 'exhausted';
  }
  if (
    (input.cooldownUntil && input.cooldownUntil > input.now) ||
    (input.suspendedUntil && input.suspendedUntil > input.now)
  ) {
    return 'cooling';
  }
  return 'ready';
}
