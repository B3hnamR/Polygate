import { strict as assert } from 'node:assert';
import {
  breakerAllow,
  breakerCanAllow,
  breakerCooldown,
  breakerFailure,
  breakerReset,
  breakerSnapshot,
  breakerSuccess,
  breakerTrip,
  computePoolAvailability,
  pickPoolCandidateIndex,
  type BreakerCore,
  type PoolAccountSummary,
  type PoolCandidate,
} from '../backend/providers/freebuff/pool-policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

export function verifyFreebuffPool(bridge: ProviderBridge) {
  let count = 0;
  let ref: BreakerCore = {
    state: 'closed',
    consecutiveFailures: 0,
    halfOpenSuccesses: 0,
    openUntil: null,
    probing: false,
    trips: 0,
  };
  let act: BreakerCore = { ...ref };

  const steps: Array<{ kind: string; now: number; seconds?: number }> = [
    { kind: 'can_allow', now: 1000 },
    { kind: 'allow', now: 1000 },
    { kind: 'failure', now: 1000 },
    { kind: 'failure', now: 1100 },
    { kind: 'failure', now: 1200 },
    { kind: 'success', now: 1250 },
    { kind: 'failure', now: 1300 },
    { kind: 'failure', now: 1400 },
    { kind: 'failure', now: 1500 },
    { kind: 'failure', now: 1600 },
    { kind: 'can_allow', now: 2000 },
    { kind: 'snapshot', now: 2000 },
    { kind: 'allow', now: 2000 },
    { kind: 'can_allow', now: 61_600 },
    { kind: 'snapshot', now: 61_600 },
    { kind: 'allow', now: 61_600 },
    { kind: 'allow', now: 61_601 },
    { kind: 'can_allow', now: 61_601 },
    { kind: 'success', now: 61_700 },
    { kind: 'allow', now: 61_800 },
    { kind: 'success', now: 61_900 },
    { kind: 'trip', now: 70_000 },
    { kind: 'allow', now: 190_000 },
    { kind: 'failure', now: 190_100 },
    { kind: 'cooldown', now: 200_000, seconds: 0.2 },
    { kind: 'cooldown', now: 200_000, seconds: 9999 },
    { kind: 'snapshot', now: 201_000 },
    { kind: 'reset', now: 202_000 },
    { kind: 'snapshot', now: 202_000 },
  ];

  for (const s of steps) {
    switch (s.kind) {
      case 'can_allow':
        assert.equal(breakerCanAllow(act, s.now, bridge), breakerCanAllow(ref, s.now));
        break;
      case 'allow': {
        const r = breakerAllow(ref, s.now);
        const a = breakerAllow(act, s.now, bridge);
        assert.deepEqual(a, r);
        ref = r.breaker;
        act = a.breaker;
        break;
      }
      case 'success':
        ref = breakerSuccess(ref);
        act = breakerSuccess(act, bridge);
        assert.deepEqual(act, ref);
        break;
      case 'failure':
        ref = breakerFailure(ref, s.now);
        act = breakerFailure(act, s.now, bridge);
        assert.deepEqual(act, ref);
        break;
      case 'trip':
        ref = breakerTrip(ref, s.now);
        act = breakerTrip(act, s.now, bridge);
        assert.deepEqual(act, ref);
        break;
      case 'cooldown':
        ref = breakerCooldown(ref, s.seconds ?? 0, s.now);
        act = breakerCooldown(act, s.seconds ?? 0, s.now, bridge);
        assert.deepEqual(act, ref);
        break;
      case 'reset':
        ref = breakerReset(ref);
        act = breakerReset(act, bridge);
        assert.deepEqual(act, ref);
        break;
      case 'snapshot':
        assert.deepEqual(breakerSnapshot(act, s.now, bridge), breakerSnapshot(ref, s.now));
        break;
    }
    count++;
  }

  const candidateSets: PoolCandidate[][] = [
    [],
    [{ eligible: false, allowed: true, score: 0, lastUsed: 0 }],
    [{ eligible: true, allowed: false, score: 0, lastUsed: 0 }],
    [
      { eligible: true, allowed: true, score: -25, lastUsed: 1 },
      { eligible: true, allowed: true, score: 0, lastUsed: 50 },
      { eligible: true, allowed: true, score: 0, lastUsed: 10 },
      { eligible: true, allowed: true, score: 0, lastUsed: 10 },
    ],
  ];
  for (const list of candidateSets) {
    assert.equal(pickPoolCandidateIndex(list, bridge), pickPoolCandidateIndex(list));
    count++;
  }

  const accountSets: PoolAccountSummary[][] = [
    [],
    [
      { kind: 'cookie', enabled: true, allowed: true, freebucksBalance: 1.234, dailyRemaining: 5.556, hasStreak: true },
      { kind: 'bearer', enabled: true, allowed: false, freebucksBalance: 2.345, dailyRemaining: null, hasStreak: false },
      { kind: 'bearer', enabled: false, allowed: false, freebucksBalance: null, dailyRemaining: 0, hasStreak: true },
    ],
  ];
  for (const accts of accountSets) {
    for (const ws of [false, true]) {
      assert.deepEqual(
        computePoolAvailability(accts, ws, !ws, bridge),
        computePoolAvailability(accts, ws, !ws),
      );
      count++;
    }
  }

  return count;
}
