import { updateEconomy } from './economy';
import { buildFreebuffProbeSnapshot, projectFreebuffProbe } from './probe-state';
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

function isStillActiveAccount(acct: FreebuffAccount, wasRegistered: boolean): boolean {
  return !wasRegistered || freebuffAccounts().includes(acct);
}

function removedResult(acct: FreebuffAccount) {
  return {
    ok: false,
    id: acct.id,
    kind: acct.kind,
    removed: true,
    error: 'Freebuff account was removed during refresh',
  };
}

function assignRateLimits(acct: FreebuffAccount, raw: unknown): void {
  if (raw && typeof raw === 'object' && !Array.isArray(raw)) {
    acct.rateLimitsByModel = raw as Record<string, any>;
  }
}

export async function probeFreebuffAccount(acct: FreebuffAccount, routeId: string = freebuffRouteId()) {
  const now = Date.now();
  const wasRegistered = freebuffAccounts().includes(acct);
  let commitResult: any;

  try {
    if (acct.kind === 'cookie') {
      const [fb, auth] = await Promise.all([
        webFreebuffSession(acct.token, routeId),
        webAuthSession(acct.token, routeId).catch(() => null),
      ]);
      if (!isStillActiveAccount(acct, wasRegistered)) return removedResult(acct);
      const snapshot = buildFreebuffProbeSnapshot('cookie', acct.freebucks, fb, now);
      const projection = projectFreebuffProbe(snapshot, freebuffPolicy);

      if (auth?.user?.email) acct.email = String(auth.user.email);
      if (auth?.user?.id) acct.userId = String(auth.user.id);
      if (auth?.user?.name && (!acct.name || acct.name.startsWith('web-'))) {
        acct.name = String(auth.user.name).slice(0, 80);
      }
      Object.assign(acct, projection.patch);
      assignRateLimits(acct, fb?.rateLimitsByModel);
      acct.lastError = projection.errorKind === 'country_blocked'
        ? redactError(String(fb?.countryBlockReason), 300)
        : '';
      commitResult = {
        ok: projection.ok,
        id: acct.id,
        kind: acct.kind,
        accessTier: acct.accessTier || '',
        freebucksBalance: acct.freebucksBalance ?? null,
        dailyRemaining: acct.dailyRemaining ?? null,
      };
    } else {
      const [sess, me, streak, cloudTurns] = await Promise.all([
        bearerGetSession(acct.token, acct.instanceId || undefined, routeId, undefined, { userId: acct.userId }),
        freebuffGetMe(acct.token, routeId).catch(() => null),
        freebuffGetStreak(acct.token, routeId).catch(() => null),
        freebuffCheckCloudTurns(acct.token, routeId).catch(() => null),
      ]);
      if (!isStillActiveAccount(acct, wasRegistered)) return removedResult(acct);
      const snapshot = buildFreebuffProbeSnapshot('bearer', acct.freebucks, sess, now, { streak, cloudTurns });
      const projection = projectFreebuffProbe(snapshot, freebuffPolicy);

      if (freebuffState().catalogEnabled !== false) {
        await freebuffCatalogManager.fetchForAccount(acct, routeId).catch(() => {});
        if (!isStillActiveAccount(acct, wasRegistered)) return removedResult(acct);
      }

      if (me && typeof me === 'object') {
        if (typeof me.id === 'string' && me.id) acct.userId = me.id;
        if (typeof me.email === 'string' && me.email) acct.email = me.email;
      }
      acct.instanceId = (sess?.instance_id || sess?.instanceId || acct.instanceId) as string | undefined;
      Object.assign(acct, projection.patch);
      assignRateLimits(acct, sess?.rate_limits_by_model ?? sess?.rateLimitsByModel);
      acct.lastError = projection.errorKind === 'session_blocked'
        ? redactError(String(sess?.message || sess?.error || `Freebuff session ${projection.blockedReason}`), 300)
        : '';
      commitResult = {
        ok: projection.ok,
        id: acct.id,
        kind: acct.kind,
        accessTier: acct.accessTier || '',
        sessionStatus: acct.sessionStatus || '',
        freebucksBalance: acct.freebucksBalance ?? null,
        dailyRemaining: acct.dailyRemaining ?? null,
        ...(projection.ok ? {} : { error: acct.lastError }),
      };
    }
  } catch (e: any) {
    if (!isStillActiveAccount(acct, wasRegistered)) return removedResult(acct);
    acct.status = 'error';
    acct.lastError = redactError(String(e?.message || e), 300);
    acct.lastErrAt = now;
    acct.checkedAt = now;
    persist();
    return { ok: false, id: acct.id, kind: acct.kind, error: acct.lastError };
  }

  // Persist outside the upstream-failure catch so a write failure is never
  // misclassified as a probe error or written twice.
  if (!isStillActiveAccount(acct, wasRegistered)) return removedResult(acct);
  persist();
  return commitResult;
}

export async function probeAllFreebuffAccounts(routeId: string = freebuffRouteId()) {
  const list = [...freebuffAccounts()];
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
