import type { FreebuffAccount, FreebuffFreebucksSnapshot, FreebuffSubscriptionSnapshot } from '../../types';

export function updateEconomy(acct: Partial<FreebuffAccount>, src: any): void {
  if (!src || typeof src !== 'object') return;
  const fb = src.freebucks;
  if (fb && typeof fb === 'object') {
    const prev: FreebuffFreebucksSnapshot = acct.freebucks ? { ...acct.freebucks } : {};
    if (fb.daily && typeof fb.daily === 'object') {
      const limit = Number(fb.daily.limit) || 0;
      const spent = Number(fb.daily.spent) || 0;
      const remaining = typeof fb.daily.remaining === 'number' ? fb.daily.remaining : Math.max(0, limit - spent);
      prev.daily = {
        limit,
        spent,
        remaining,
        ...(typeof fb.daily.streakBonus === 'number' ? { streakBonus: fb.daily.streakBonus } : {}),
        ...(typeof fb.daily.resetAt === 'string' ? { resetAt: fb.daily.resetAt } : {}),
        ...(typeof fb.daily.note === 'string' ? { note: fb.daily.note } : {}),
        ...(Array.isArray(fb.daily.openHours) ? { openHours: fb.daily.openHours } : {}),
      };
      acct.dailyRemaining = remaining;
      acct.dailyLimit = limit;
      if (typeof fb.daily.resetAt === 'string') acct.dailyResetAt = fb.daily.resetAt;
    }
    if (fb.wallet && typeof fb.wallet === 'object' && typeof fb.wallet.balance === 'number') {
      prev.wallet = {
        balance: fb.wallet.balance,
        ...(typeof fb.wallet.monthlyBonus === 'number' ? { monthlyBonus: fb.wallet.monthlyBonus } : {}),
        ...(fb.wallet.monthlyUsage && typeof fb.wallet.monthlyUsage === 'object'
          ? { monthlyUsage: fb.wallet.monthlyUsage }
          : {}),
        ...(typeof fb.wallet.nextBonusAt === 'string' ? { nextBonusAt: fb.wallet.nextBonusAt } : {}),
      };
      acct.freebucksBalance = fb.wallet.balance;
    } else if (typeof fb.balance === 'number') {
      acct.freebucksBalance = fb.balance;
      prev.wallet = { ...(prev.wallet || {}), balance: fb.balance };
    }
    if (fb.monthlyAllowance && typeof fb.monthlyAllowance === 'object') {
      prev.monthlyAllowance = {
        limitUsd: Number(fb.monthlyAllowance.limitUsd) || 0,
        spentUsd: Number(fb.monthlyAllowance.spentUsd) || 0,
        remainingUsd: Number(fb.monthlyAllowance.remainingUsd) || 0,
        ...(typeof fb.monthlyAllowance.resetAt === 'string' ? { resetAt: fb.monthlyAllowance.resetAt } : {}),
      };
    }
    if (fb.prices && typeof fb.prices === 'object') {
      prev.prices = fb.prices;
    }
    if (Array.isArray(fb.refunds)) {
      prev.refunds = fb.refunds;
    }
    acct.freebucks = prev;
  }

  const sub = src.subscription;
  if (sub && typeof sub === 'object') {
    const tier = sub.tier || sub.currentTier;
    const usage = sub.usage;
    const parsedSub: FreebuffSubscriptionSnapshot = {
      ...(typeof sub.tierId === 'string'
        ? { tierId: sub.tierId }
        : typeof tier?.id === 'string'
          ? { tierId: tier.id }
          : {}),
      ...(typeof sub.displayName === 'string'
        ? { displayName: sub.displayName }
        : typeof tier?.displayName === 'string'
          ? { displayName: tier.displayName }
          : {}),
      active: Boolean(sub.active ?? (sub.status === 'active' ? true : undefined) ?? tier?.id),
      ...(usage && typeof usage === 'object' ? { usage } : {}),
    };
    acct.subscription = parsedSub;
  }
}
