import { transform, type ProviderBridge } from '../native-transform';

export const FAILURE_THRESHOLD = 4;
export const HALF_OPEN_SUCCESS_TO_CLOSE = 2;
export const BASE_COOLDOWN_MS = 60_000;
export const MAX_COOLDOWN_MS = 600_000;

export type PoolCircuitState = 'closed' | 'open' | 'half_open';

export type BreakerCore = {
  state: PoolCircuitState;
  consecutiveFailures: number;
  halfOpenSuccesses: number;
  openUntil: number | null;
  probing: boolean;
  trips: number;
};

export type PoolCandidate = {
  eligible: boolean;
  allowed: boolean;
  score: number;
  lastUsed: number;
};

export type PoolAccountSummary = {
  kind: 'cookie' | 'bearer';
  enabled: boolean;
  allowed: boolean;
  freebucksBalance: number | null;
  dailyRemaining: number | null;
  hasStreak: boolean;
};

export type PoolAvailability = {
  total: number;
  enabled: number;
  ready: number;
  cooling: number;
  cookieCount: number;
  bearerCount: number;
  totalFreebucks: number;
  totalDailyRemaining: number;
  activeStreaks: number;
  workspaceEnabled: boolean;
  deviceWorkerRunning: boolean;
};

const VALID_STATES = new Set<PoolCircuitState>(['closed', 'open', 'half_open']);
const BREAKER_KEYS = new Set([
  'state',
  'consecutiveFailures',
  'halfOpenSuccesses',
  'openUntil',
  'probing',
  'trips',
]);

function isPlainObject(v: unknown): v is Record<string, any> {
  return !!v && typeof v === 'object' && !Array.isArray(v);
}

function isNonNegInt(v: unknown): v is number {
  return typeof v === 'number' && Number.isInteger(v) && v >= 0 && Number.isSafeInteger(v);
}

function isValidBreaker(v: unknown): v is BreakerCore {
  if (!isPlainObject(v)) return false;
  for (const key of Object.keys(v)) {
    if (!BREAKER_KEYS.has(key)) return false;
  }
  return (
    VALID_STATES.has(v.state) &&
    isNonNegInt(v.consecutiveFailures) &&
    isNonNegInt(v.halfOpenSuccesses) &&
    (v.openUntil === null || (typeof v.openUntil === 'number' && Number.isFinite(v.openUntil))) &&
    typeof v.probing === 'boolean' &&
    isNonNegInt(v.trips)
  );
}

function callPool(command: object, bridge?: ProviderBridge) {
  const invalid = () => Error('Invalid native Freebuff pool policy result.');
  if (!bridge) return null;
  return { result: transform({ op: 'pool', command }, bridge, invalid), invalid };
}

function tripLocal(b: BreakerCore, now: number): BreakerCore {
  const trips = b.trips + 1;
  const shift = Math.max(0, Math.min(trips, 5) - 1);
  const cd = Math.min(BASE_COOLDOWN_MS * (1 << shift), MAX_COOLDOWN_MS);
  return {
    state: 'open',
    consecutiveFailures: FAILURE_THRESHOLD,
    halfOpenSuccesses: 0,
    openUntil: now + cd,
    probing: false,
    trips,
  };
}

export function breakerCanAllow(breaker: BreakerCore, now: number, bridge?: ProviderBridge): boolean {
  const native = callPool({ action: 'can_allow', breaker, now }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || typeof native.result.allowed !== 'boolean') throw native.invalid();
    return native.result.allowed;
  }
  if (breaker.state === 'closed') return true;
  if (breaker.state === 'half_open') return !breaker.probing;
  return breaker.openUntil !== null && now >= breaker.openUntil;
}

export function breakerAllow(
  breaker: BreakerCore,
  now: number,
  bridge?: ProviderBridge,
): { allowed: boolean; breaker: BreakerCore } {
  const native = callPool({ action: 'allow', breaker, now }, bridge);
  if (native) {
    if (
      !isPlainObject(native.result) ||
      typeof native.result.allowed !== 'boolean' ||
      !isValidBreaker(native.result.breaker)
    ) {
      throw native.invalid();
    }
    return { allowed: native.result.allowed, breaker: native.result.breaker };
  }
  if (breaker.state === 'closed') return { allowed: true, breaker: { ...breaker } };
  if (breaker.state === 'half_open') {
    if (breaker.probing) return { allowed: false, breaker: { ...breaker } };
    return { allowed: true, breaker: { ...breaker, probing: true } };
  }
  if (breaker.openUntil !== null && now >= breaker.openUntil) {
    return {
      allowed: true,
      breaker: { ...breaker, state: 'half_open', halfOpenSuccesses: 0, probing: true },
    };
  }
  return { allowed: false, breaker: { ...breaker } };
}

export function breakerSuccess(breaker: BreakerCore, bridge?: ProviderBridge): BreakerCore {
  const native = callPool({ action: 'success', breaker }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || !isValidBreaker(native.result.breaker)) throw native.invalid();
    return native.result.breaker;
  }
  const next: BreakerCore = { ...breaker, consecutiveFailures: 0, probing: false };
  if (next.state === 'half_open') {
    next.halfOpenSuccesses += 1;
    if (next.halfOpenSuccesses >= HALF_OPEN_SUCCESS_TO_CLOSE) {
      next.state = 'closed';
      next.openUntil = null;
      next.halfOpenSuccesses = 0;
    }
  }
  return next;
}

export function breakerFailure(breaker: BreakerCore, now: number, bridge?: ProviderBridge): BreakerCore {
  const native = callPool({ action: 'failure', breaker, now }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || !isValidBreaker(native.result.breaker)) throw native.invalid();
    return native.result.breaker;
  }
  const next: BreakerCore = {
    ...breaker,
    consecutiveFailures: breaker.consecutiveFailures + 1,
    probing: false,
  };
  if (next.state === 'half_open' || (next.state === 'closed' && next.consecutiveFailures >= FAILURE_THRESHOLD)) {
    return tripLocal(next, now);
  }
  return next;
}

export function breakerTrip(breaker: BreakerCore, now: number, bridge?: ProviderBridge): BreakerCore {
  const native = callPool({ action: 'trip', breaker, now }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || !isValidBreaker(native.result.breaker)) throw native.invalid();
    return native.result.breaker;
  }
  return tripLocal(breaker, now);
}

export function breakerCooldown(
  breaker: BreakerCore,
  seconds: number,
  now: number,
  bridge?: ProviderBridge,
): BreakerCore {
  const safeSeconds = Number.isFinite(seconds) ? seconds : 0;
  const native = callPool({ action: 'cooldown', breaker, seconds: safeSeconds, now }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || !isValidBreaker(native.result.breaker)) throw native.invalid();
    return native.result.breaker;
  }
  const ms = Math.max(1000, Math.min(safeSeconds * 1000, MAX_COOLDOWN_MS));
  return {
    state: 'open',
    consecutiveFailures: FAILURE_THRESHOLD,
    halfOpenSuccesses: 0,
    openUntil: now + ms,
    probing: false,
    trips: breaker.trips + 1,
  };
}

export function breakerReset(breaker: BreakerCore, bridge?: ProviderBridge): BreakerCore {
  const native = callPool({ action: 'reset', breaker }, bridge);
  if (native) {
    if (!isPlainObject(native.result) || !isValidBreaker(native.result.breaker)) throw native.invalid();
    return native.result.breaker;
  }
  return {
    state: 'closed',
    consecutiveFailures: 0,
    halfOpenSuccesses: 0,
    openUntil: null,
    probing: false,
    trips: breaker.trips,
  };
}

export function breakerSnapshot(
  breaker: BreakerCore,
  now: number,
  bridge?: ProviderBridge,
): { state: PoolCircuitState; cooldownSeconds: number | null } {
  const native = callPool({ action: 'snapshot', breaker, now }, bridge);
  if (native) {
    if (
      !isPlainObject(native.result) ||
      !VALID_STATES.has(native.result.state) ||
      (native.result.cooldownSeconds !== null && !Number.isFinite(native.result.cooldownSeconds))
    ) {
      throw native.invalid();
    }
    return {
      state: native.result.state,
      cooldownSeconds: native.result.cooldownSeconds,
    };
  }
  const cooldownSeconds =
    breaker.openUntil !== null && breaker.openUntil > now
      ? Math.ceil((breaker.openUntil - now) / 1000)
      : null;
  const effectiveState: PoolCircuitState =
    breaker.state === 'open' && breaker.openUntil !== null && now >= breaker.openUntil
      ? 'half_open'
      : breaker.state;
  return { state: effectiveState, cooldownSeconds };
}

export function pickPoolCandidateIndex(
  candidates: PoolCandidate[],
  bridge?: ProviderBridge,
): number | null {
  const native = callPool({ action: 'pick', candidates }, bridge);
  if (native) {
    const idx = native.result?.index;
    if (idx === null) return null;
    if (!isNonNegInt(idx) || idx >= candidates.length || !candidates[idx].eligible || !candidates[idx].allowed) {
      throw native.invalid();
    }
    return idx;
  }
  let chosen: number | null = null;
  let bestScore = -Infinity;
  let bestUsed = Infinity;
  for (let i = 0; i < candidates.length; i++) {
    const c = candidates[i];
    if (!c.eligible || !c.allowed) continue;
    if (c.score > bestScore || (c.score === bestScore && c.lastUsed < bestUsed)) {
      chosen = i;
      bestScore = c.score;
      bestUsed = c.lastUsed;
    }
  }
  return chosen;
}

export function computePoolAvailability(
  accounts: PoolAccountSummary[],
  workspaceEnabled: boolean,
  deviceWorkerRunning: boolean,
  bridge?: ProviderBridge,
): PoolAvailability {
  const native = callPool({ action: 'availability', accounts, workspaceEnabled, deviceWorkerRunning }, bridge);
  if (native) {
    const r = native.result;
    if (
      !isPlainObject(r) ||
      !isNonNegInt(r.total) ||
      r.total !== accounts.length ||
      !isNonNegInt(r.enabled) ||
      !isNonNegInt(r.ready) ||
      !isNonNegInt(r.cooling) ||
      !isNonNegInt(r.cookieCount) ||
      !isNonNegInt(r.bearerCount) ||
      typeof r.totalFreebucks !== 'number' ||
      !Number.isFinite(r.totalFreebucks) ||
      typeof r.totalDailyRemaining !== 'number' ||
      !Number.isFinite(r.totalDailyRemaining) ||
      !isNonNegInt(r.activeStreaks) ||
      typeof r.workspaceEnabled !== 'boolean' ||
      typeof r.deviceWorkerRunning !== 'boolean'
    ) {
      throw native.invalid();
    }
    return r as PoolAvailability;
  }
  let enabled = 0;
  let ready = 0;
  let cooling = 0;
  let cookieCount = 0;
  let bearerCount = 0;
  let totalFreebucks = 0;
  let totalDailyRemaining = 0;
  let activeStreaks = 0;
  for (const a of accounts) {
    if (a.kind === 'cookie') cookieCount++;
    else bearerCount++;
    if (typeof a.freebucksBalance === 'number' && Number.isFinite(a.freebucksBalance)) {
      totalFreebucks += a.freebucksBalance;
    }
    if (typeof a.dailyRemaining === 'number' && Number.isFinite(a.dailyRemaining)) {
      totalDailyRemaining += a.dailyRemaining;
    }
    if (a.hasStreak) activeStreaks++;
    if (!a.enabled) continue;
    enabled++;
    if (a.allowed) ready++;
    else cooling++;
  }
  return {
    total: accounts.length,
    enabled,
    ready,
    cooling,
    cookieCount,
    bearerCount,
    totalFreebucks: Math.round(totalFreebucks * 100) / 100,
    totalDailyRemaining: Math.round(totalDailyRemaining * 100) / 100,
    activeStreaks,
    workspaceEnabled,
    deviceWorkerRunning,
  };
}
