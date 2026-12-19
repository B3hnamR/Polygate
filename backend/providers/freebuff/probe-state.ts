import { transform, type ProviderBridge } from '../native-transform';
import { isValidEconomyField, updateEconomy } from './economy';
import type {
  FreebuffAccount,
  FreebuffFreebucksSnapshot,
  FreebuffStreakSnapshot,
  FreebuffSubscriptionSnapshot,
} from '../../types';

export type FreebuffProbePatch = {
  sessionStatus: string;
  accessTier?: string;
  countryCode?: string;
  expiresAt?: string;
  freebucksBalance?: number;
  dailyRemaining?: number;
  dailyLimit?: number;
  dailyResetAt?: string;
  freebucks?: FreebuffFreebucksSnapshot;
  subscription?: FreebuffSubscriptionSnapshot;
  streak?: FreebuffStreakSnapshot;
  cloudTurns?: { enabled: boolean; arm: string | null; checkedAt?: number };
  status: 'ok' | 'error';
  checkedAt: number;
};

export type FreebuffProbeProjection = {
  ok: boolean;
  status: 'ok' | 'error';
  errorKind: 'country_blocked' | 'session_blocked' | null;
  blockedReason: string | null;
  patch: FreebuffProbePatch;
};

export type FreebuffProbeSnapshot =
  | {
      kind: 'cookie';
      now: number;
      previous: FreebuffFreebucksSnapshot | null;
      freebucks: any;
      subscription: any;
      status: any;
      accessTier: any;
      countryCode: any;
      countryBlocked: boolean;
    }
  | {
      kind: 'bearer';
      now: number;
      previous: FreebuffFreebucksSnapshot | null;
      freebucks: any;
      subscription: any;
      status: any;
      expiresAt: any;
      accessTier: any;
      countryCode: any;
      streak: any;
      cloudTurns: any;
    };

const BLOCKED_STATUSES = new Set(['disabled', 'country_blocked', 'banned']);

function isPlainObject(value: unknown): value is Record<string, any> {
  return !!value && typeof value === 'object' && !Array.isArray(value);
}

function sanitizeStreakInput(src: any) {
  if (!isPlainObject(src)) return null;
  return {
    streak: src.streak ?? null,
    todayUsed: src.todayUsed ?? null,
    todayCredited: src.todayCredited ?? null,
    freebucksDailyBonus: src.freebucksDailyBonus ?? null,
    nextResetAt: src.nextResetAt ?? null,
    timeZone: src.timeZone ?? null,
  };
}

function sanitizeCloudTurnsInput(src: any) {
  if (!isPlainObject(src)) return null;
  return {
    cloudTurns: src.cloudTurns ?? null,
    arm: src.arm ?? null,
  };
}

export function buildFreebuffProbeSnapshot(
  kind: 'cookie' | 'bearer',
  previous: FreebuffFreebucksSnapshot | undefined,
  src: any,
  now: number,
  extras?: { streak?: any; cloudTurns?: any },
): FreebuffProbeSnapshot {
  const base = {
    now,
    previous: previous ?? null,
    freebucks: src?.freebucks ?? null,
    subscription: src?.subscription ?? null,
    status: src?.status ?? null,
  };
  if (kind === 'cookie') {
    return {
      kind: 'cookie',
      ...base,
      accessTier: src?.accessTier ?? null,
      countryCode: src?.countryCode ?? null,
      countryBlocked: Boolean(src?.countryBlockReason),
    };
  }
  return {
    kind: 'bearer',
    ...base,
    expiresAt: src?.expires_at ?? src?.expiresAt ?? null,
    accessTier: src?.access_tier ?? src?.accessTier ?? null,
    countryCode: src?.country_code ?? src?.countryCode ?? null,
    streak: sanitizeStreakInput(extras?.streak),
    cloudTurns: sanitizeCloudTurnsInput(extras?.cloudTurns),
  };
}

function validStreakPatch(value: unknown, now: number): boolean {
  if (!isPlainObject(value)) return false;
  if (typeof value.streak !== 'number' || !Number.isFinite(value.streak)) return false;
  if (typeof value.todayUsed !== 'boolean') return false;
  if (value.checkedAt !== now) return false;
  if (value.nextResetAt !== undefined && typeof value.nextResetAt !== 'string') return false;
  if (value.timeZone !== undefined && typeof value.timeZone !== 'string') return false;
  for (const key of Object.keys(value)) {
    if (!['streak', 'todayUsed', 'todayCredited', 'freebucksDailyBonus', 'nextResetAt', 'timeZone', 'checkedAt'].includes(key)) {
      return false;
    }
  }
  return true;
}

function validCloudTurnsPatch(value: unknown, now: number): boolean {
  if (!isPlainObject(value)) return false;
  if (typeof value.enabled !== 'boolean') return false;
  if (value.arm !== null && typeof value.arm !== 'string') return false;
  if (value.checkedAt !== now) return false;
  for (const key of Object.keys(value)) {
    if (!['enabled', 'arm', 'checkedAt'].includes(key)) return false;
  }
  return true;
}

function validProbeProjection(
  result: any,
  snapshot: FreebuffProbeSnapshot,
): result is FreebuffProbeProjection {
  if (!isPlainObject(result)) return false;
  const expectedOk = result.status === 'ok';
  if (result.status !== 'ok' && result.status !== 'error') return false;
  if (result.ok !== expectedOk) return false;
  if (result.errorKind !== null && result.errorKind !== 'country_blocked' && result.errorKind !== 'session_blocked') {
    return false;
  }
  if (snapshot.kind === 'cookie' && result.errorKind === 'session_blocked') return false;
  if (snapshot.kind === 'bearer' && result.errorKind === 'country_blocked') return false;
  if (result.ok && result.errorKind !== null) return false;
  if (!result.ok && result.errorKind === null) return false;
  if (result.ok && result.blockedReason !== null) return false;
  if (!result.ok && typeof result.blockedReason !== 'string') return false;
  if (!isPlainObject(result.patch)) return false;
  const patch = result.patch;
  if (patch.status !== result.status || patch.checkedAt !== snapshot.now) return false;
  if (typeof patch.sessionStatus !== 'string') return false;
  for (const [key, value] of Object.entries(patch)) {
    if (key === 'status' || key === 'checkedAt' || key === 'sessionStatus') continue;
    if (key === 'accessTier' || key === 'countryCode' || (key === 'expiresAt' && snapshot.kind === 'bearer')) {
      if (typeof value !== 'string') return false;
      continue;
    }
    if (key === 'streak' && snapshot.kind === 'bearer') {
      if (!validStreakPatch(value, snapshot.now)) return false;
      continue;
    }
    if (key === 'cloudTurns' && snapshot.kind === 'bearer') {
      if (!validCloudTurnsPatch(value, snapshot.now)) return false;
      continue;
    }
    if (!isValidEconomyField(key, value)) return false;
  }
  return true;
}

export function projectFreebuffProbe(
  snapshot: FreebuffProbeSnapshot,
  bridge?: ProviderBridge,
): FreebuffProbeProjection {
  if (bridge) {
    const invalid = () => Error('Invalid native Freebuff probe update.');
    const result = transform({ op: 'probe', snapshot }, bridge, invalid);
    if (!validProbeProjection(result, snapshot)) throw invalid();
    return result;
  }
  const econHolder: Partial<FreebuffAccount> =
    isPlainObject(snapshot.freebucks) && snapshot.previous
      ? { freebucks: structuredClone(snapshot.previous) }
      : {};
  updateEconomy(econHolder, {
    freebucks: snapshot.freebucks,
    subscription: snapshot.subscription,
  });
  const patch: FreebuffProbePatch = {
    ...econHolder,
    sessionStatus: '',
    status: 'ok',
    checkedAt: snapshot.now,
  };
  if (typeof snapshot.accessTier === 'string') patch.accessTier = snapshot.accessTier;
  if (typeof snapshot.countryCode === 'string') patch.countryCode = snapshot.countryCode;

  if (snapshot.kind === 'cookie') {
    patch.sessionStatus = typeof snapshot.status === 'string' ? snapshot.status : 'ok';
    const blocked = snapshot.countryBlocked;
    patch.status = blocked ? 'error' : 'ok';
    return {
      ok: !blocked,
      status: patch.status,
      errorKind: blocked ? 'country_blocked' : null,
      blockedReason: blocked ? 'country_blocked' : null,
      patch,
    };
  }

  patch.sessionStatus = typeof snapshot.status === 'string' ? snapshot.status : '';
  if (typeof snapshot.expiresAt === 'string') patch.expiresAt = snapshot.expiresAt;
  if (
    isPlainObject(snapshot.streak) &&
    typeof snapshot.streak.streak === 'number' &&
    Number.isFinite(snapshot.streak.streak)
  ) {
    patch.streak = {
      streak: snapshot.streak.streak,
      todayUsed: Boolean(snapshot.streak.todayUsed),
      todayCredited: snapshot.streak.todayCredited ?? null,
      freebucksDailyBonus: snapshot.streak.freebucksDailyBonus ?? null,
      ...(typeof snapshot.streak.nextResetAt === 'string' ? { nextResetAt: snapshot.streak.nextResetAt } : {}),
      ...(typeof snapshot.streak.timeZone === 'string' ? { timeZone: snapshot.streak.timeZone } : {}),
      checkedAt: snapshot.now,
    };
  }
  if (
    isPlainObject(snapshot.cloudTurns) &&
    typeof snapshot.cloudTurns.cloudTurns === 'boolean'
  ) {
    patch.cloudTurns = {
      enabled: snapshot.cloudTurns.cloudTurns,
      arm: typeof snapshot.cloudTurns.arm === 'string' ? snapshot.cloudTurns.arm : null,
      checkedAt: snapshot.now,
    };
  }
  const normalized = patch.sessionStatus.trim().toLowerCase();
  const bad = BLOCKED_STATUSES.has(normalized);
  patch.status = bad ? 'error' : 'ok';
  return {
    ok: !bad,
    status: patch.status,
    errorKind: bad ? 'session_blocked' : null,
    blockedReason: bad ? normalized : null,
    patch,
  };
}
