import {updateEconomy} from './economy';
import { freebuffPolicy, persist, redactError } from '../../state';
import { freebuffAccounts, freebuffRouteId, freebuffState } from './pool';
import { freebuffCatalogManager } from './catalog';
import { freebuffCheckCloudTurns, freebuffGetMe, freebuffGetStreak } from './extras';
import type { FreebuffAccount } from '../../types';
import { webFreebuffSession, webAuthSession } from './web-client';
import { bearerGetSession } from './session-client';

// ===========================================================================
// Freebucks & Subscription Normalization + Unified Account Probe
// ===========================================================================

export function parseFreebuffEconomyIntoAccount(acct: FreebuffAccount, src: any): void {
  updateEconomy(acct, src, freebuffPolicy);
}

export async function probeFreebuffAccount(acct: FreebuffAccount, routeId: string = freebuffRouteId()) {
  const now = Date.now();
  try {
    if (acct.kind === 'cookie') {
      const [fb, auth] = await Promise.all([
        webFreebuffSession(acct.token, routeId),
        webAuthSession(acct.token, routeId).catch(() => null),
      ]);
      if (auth?.user?.email) acct.email = String(auth.user.email);
      if (auth?.user?.id) acct.userId = String(auth.user.id);
      if (auth?.user?.name && (!acct.name || acct.name.startsWith('web-'))) {
        acct.name = String(auth.user.name).slice(0, 80);
      }
      acct.accessTier = typeof fb?.accessTier === 'string' ? fb.accessTier : acct.accessTier;
      acct.countryCode = typeof fb?.countryCode === 'string' ? fb.countryCode : acct.countryCode;
      acct.sessionStatus = typeof fb?.status === 'string' ? fb.status : 'ok';
      parseFreebuffEconomyIntoAccount(acct, fb);
      if (fb?.rateLimitsByModel && typeof fb.rateLimitsByModel === 'object') {
        acct.rateLimitsByModel = fb.rateLimitsByModel;
      }
      acct.status = fb?.countryBlockReason ? 'error' : 'ok';
      acct.lastError = fb?.countryBlockReason ? String(fb.countryBlockReason) : '';
      acct.checkedAt = now;
      persist();
      return {
        ok: acct.status === 'ok',
        id: acct.id,
        kind: acct.kind,
        accessTier: acct.accessTier || '',
        freebucksBalance: acct.freebucksBalance ?? null,
        dailyRemaining: acct.dailyRemaining ?? null,
      };
    }

    const [sess, me, streak, cloudTurns] = await Promise.all([
      bearerGetSession(acct.token, acct.instanceId || undefined, routeId, undefined, { userId: acct.userId }),
      freebuffGetMe(acct.token, routeId).catch(() => null),
      freebuffGetStreak(acct.token, routeId).catch(() => null),
      freebuffCheckCloudTurns(acct.token, routeId).catch(() => null),
    ]);

    if (me && typeof me === 'object') {
      if (typeof me.id === 'string' && me.id) acct.userId = me.id;
      if (typeof me.email === 'string' && me.email) acct.email = me.email;
    }

    if (streak && typeof streak === 'object' && typeof streak.streak === 'number') {
      acct.streak = {
        streak: streak.streak,
        todayUsed: !!streak.todayUsed,
        todayCredited: streak.todayCredited ?? null,
        freebucksDailyBonus: streak.freebucksDailyBonus ?? null,
        nextResetAt: typeof streak.nextResetAt === 'string' ? streak.nextResetAt : undefined,
        timeZone: typeof streak.timeZone === 'string' ? streak.timeZone : undefined,
        checkedAt: now,
      };
    }

    if (cloudTurns && typeof cloudTurns === 'object' && typeof cloudTurns.cloudTurns === 'boolean') {
      acct.cloudTurns = {
        enabled: cloudTurns.cloudTurns,
        arm: typeof cloudTurns.arm === 'string' ? cloudTurns.arm : null,
        checkedAt: now,
      };
    }

    const sessStatus = typeof sess?.status === 'string' ? sess.status : '';
    acct.sessionStatus = sessStatus;
    acct.instanceId = (sess?.instance_id || sess?.instanceId || acct.instanceId) as string | undefined;
    const exp = sess?.expires_at ?? sess?.expiresAt;
    if (typeof exp === 'string') acct.expiresAt = exp;
    const tier = sess?.access_tier ?? sess?.accessTier;
    if (typeof tier === 'string') acct.accessTier = tier;
    const cc = sess?.country_code ?? sess?.countryCode;
    if (typeof cc === 'string') acct.countryCode = cc;
    parseFreebuffEconomyIntoAccount(acct, sess);

    const rl = sess?.rate_limits_by_model ?? sess?.rateLimitsByModel;
    if (rl && typeof rl === 'object') {
      acct.rateLimitsByModel = rl;
    }

    if (freebuffState().catalogEnabled !== false) {
      await freebuffCatalogManager.fetchForAccount(acct, routeId).catch(() => {});
    }

    const lowStatus = sessStatus.trim().toLowerCase();
    const bad = lowStatus === 'disabled' || lowStatus === 'country_blocked' || lowStatus === 'banned';
    acct.status = bad ? 'error' : 'ok';
    acct.lastError = bad
      ? redactError(String(sess?.message || sess?.error || `Freebuff session ${lowStatus}`), 300)
      : '';
    acct.checkedAt = now;
    persist();
    return {
      ok: !bad,
      id: acct.id,
      kind: acct.kind,
      accessTier: acct.accessTier || '',
      sessionStatus: acct.sessionStatus || '',
      freebucksBalance: acct.freebucksBalance ?? null,
      dailyRemaining: acct.dailyRemaining ?? null,
      ...(bad ? { error: acct.lastError } : {}),
    };
  } catch (e: any) {
    acct.status = 'error';
    acct.lastError = redactError(String(e?.message || e), 300);
    acct.lastErrAt = now;
    acct.checkedAt = now;
    persist();
    return { ok: false, id: acct.id, kind: acct.kind, error: acct.lastError };
  }
}

export async function probeAllFreebuffAccounts(routeId: string = freebuffRouteId()) {
  const list = freebuffAccounts();
  let ok = 0;
  let failed = 0;
  const concurrency = 3;
  let idx = 0;
  const workers = Array.from({ length: Math.min(concurrency, Math.max(1, list.length)) }, async () => {
    while (idx < list.length) {
      const acct = list[idx++];
      const res = await probeFreebuffAccount(acct, routeId);
      if (res.ok) ok++;
      else failed++;
    }
  });
  await Promise.all(workers);
  return { total: list.length, ok, failed };
}
