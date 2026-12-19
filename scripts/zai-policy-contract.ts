import { strict as assert } from 'node:assert';
import {
  WINDOW_GRACE_MS,
  accountPoolStatePolicy,
  isModelCappedPolicy,
  isModelEligiblePolicy,
  isPlanActivePolicy,
  isPlanLostPolicy,
  isQuotaCapPolicy,
  isTrulyDeadPolicy,
  type ZaiPlanSnapshot,
  type ZaiQuotaSnapshot,
} from '../backend/providers/zai/policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

export function verifyZaiPolicy(bridge: ProviderBridge) {
  let count = 0;
  for (const code of ['WINDOW_CLOSED', 'MODEL_CAPPED', '11113', '1005', 'http_402', '402', 'other', '']) {
    assert.equal(isQuotaCapPolicy(code, bridge), isQuotaCapPolicy(code));
    count++;
  }
  const now = 5_000_000;
  const planSets: ZaiPlanSnapshot[][] = [
    [],
    [{ status: 'active', startsAt: null, endsAt: null }],
    [{ status: 'active', startsAt: now + 1000, endsAt: null }],
    [{ status: 'active', startsAt: now - 1000, endsAt: now - 1 }],
    [{ status: 'paused', startsAt: null, endsAt: null }],
  ];
  const quotas: Array<ZaiQuotaSnapshot | null> = [
    null,
    { startsAt: null, resetsAt: null, remaining: 0, pendingStartsAt: null, pendingRemaining: null },
    { startsAt: now + WINDOW_GRACE_MS, resetsAt: null, remaining: 1, pendingStartsAt: null, pendingRemaining: null },
    { startsAt: now + WINDOW_GRACE_MS + 1, resetsAt: null, remaining: 5, pendingStartsAt: null, pendingRemaining: null },
    { startsAt: null, resetsAt: now - 1, remaining: 0, pendingStartsAt: null, pendingRemaining: null },
    { startsAt: null, resetsAt: null, remaining: 0, pendingStartsAt: now - 1, pendingRemaining: 2 },
    { startsAt: null, resetsAt: null, remaining: 0, pendingStartsAt: now + 5000, pendingRemaining: 2 },
  ];
  for (const plans of planSets) {
    assert.equal(isPlanActivePolicy(plans, now, bridge), isPlanActivePolicy(plans, now));
    count++;
    for (const hasQuotas of [false, true]) {
      for (const q of quotas) {
        assert.equal(
          isModelEligiblePolicy(plans, hasQuotas, q, now, bridge),
          isModelEligiblePolicy(plans, hasQuotas, q, now),
        );
        count++;
      }
    }
  }
  for (const blocked of [false, true]) {
    for (const exhaustedUntil of [null, now - 1, now + 1000]) {
      for (const capReleaseAt of [null, now - 1, now + 1000]) {
        assert.equal(
          isModelCappedPolicy(blocked, exhaustedUntil, capReleaseAt, now, bridge),
          isModelCappedPolicy(blocked, exhaustedUntil, capReleaseAt, now),
        );
        count++;
      }
    }
  }
  for (const deathReason of ['', 'plan_lost']) {
    for (const checkedAt of [null, 0, now]) {
      for (const hasQuotaCheckError of [false, true]) {
        for (const planCount of [0, 1]) {
          const pi = { deathReason, checkedAt, hasQuotaCheckError, planCount, quotaCount: 0 };
          assert.equal(isPlanLostPolicy(pi, bridge), isPlanLostPolicy(pi));
          count++;
        }
      }
    }
  }
  for (const suspended of [false, true]) {
    for (const enabled of [false, true]) {
      for (const problemKind of ['none', 'exhausted', 'other'] as const) {
        for (const expiresAt of [null, now - 1, now + 1000]) {
          for (const planLost of [false, true]) {
            const di = {
              suspended,
              hasNonExhaustedProblem: problemKind === 'other',
              expiresAt,
              plans: planSets[1],
              planLost,
              now,
            };
            assert.equal(isTrulyDeadPolicy(di, bridge), isTrulyDeadPolicy(di));
            const si = {
              suspended,
              enabled,
              problemKind,
              expiresAt,
              plans: planSets[1],
              planLost,
              quotas: quotas[1] ? [quotas[1]] : [],
              cooldownUntil: now + 1000,
              suspendedUntil: null,
              now,
            };
            assert.equal(accountPoolStatePolicy(si, bridge), accountPoolStatePolicy(si));
            count += 2;
          }
        }
      }
    }
  }
  return count;
}
