import { strict as assert } from 'node:assert';
import {
  computeQwenHealth,
  decideQwenFailure,
  validateQwenOptionsPolicy,
} from '../backend/providers/qwenwork/policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

export function verifyQwenPolicy(bridge: ProviderBridge) {
  let count = 0;
  const base = {
    paceMs: 500,
    rateSeconds: 30,
    balanceMinutes: 10,
    refreshMinutes: 15,
    loginMinutes: 5,
    effort: 'auto',
    fallback: true,
  };
  for (const input of [
    base,
    { ...base, paceMs: 99 },
    { ...base, paceMs: 10_001 },
    { ...base, rateSeconds: 4 },
    { ...base, balanceMinutes: 0 },
    { ...base, refreshMinutes: -1 },
    { ...base, loginMinutes: 31 },
    { ...base, effort: 'invalid' },
    { ...base, fallback: 'yes' },
  ]) {
    assert.deepEqual(validateQwenOptionsPolicy(input, bridge), validateQwenOptionsPolicy(input));
    count++;
  }
  for (const status of [200, 400, 401, 402, 403, 429, 500]) {
    for (const emptyBalance of [false, true]) {
      for (const hasRetried of [false, true]) {
        for (const hasNext of [false, true]) {
          for (const retryAfterSeconds of [0, 45]) {
            for (const failures of [0, 1, 4]) {
              const input = {
                status,
                emptyBalance,
                hasRetried,
                hasNext,
                retryAfterSeconds,
                failures,
                rateSeconds: 30,
                balanceMinutes: 10,
                now: 5000,
              };
              assert.deepEqual(decideQwenFailure(input, bridge), decideQwenFailure(input));
              count++;
            }
          }
        }
      }
    }
  }
  const accounts = [
    { usable: true, disabled: false, credits: 5 },
    { usable: true, disabled: false, credits: 0 },
    { usable: false, disabled: true, credits: null },
  ];
  assert.deepEqual(computeQwenHealth(accounts, bridge), computeQwenHealth(accounts));
  count++;
  return count;
}
