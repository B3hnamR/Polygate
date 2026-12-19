import { strict as assert } from 'node:assert';
import {
  computeWorkbuddyHealth,
  computeWorkbuddyTokenExpiry,
  decideWorkbuddyFailure,
  validateWorkbuddySchedule,
} from '../backend/providers/workbuddy/policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

export function verifyWorkbuddyPolicy(bridge: ProviderBridge) {
  let count = 0;
  for (const status of [200, 400, 401, 402, 403, 429, 500, 503]) {
    for (const hasRefresh of [false, true]) {
      for (const retriedAuth of [false, true]) {
        for (const hasNext of [false, true]) {
          for (const aborted of [false, true]) {
            const input = { status, hasRefresh, retriedAuth, hasNext, aborted };
            assert.deepEqual(decideWorkbuddyFailure(input, bridge), decideWorkbuddyFailure(input));
            count++;
          }
        }
      }
    }
  }
  const accounts = [
    { paused: false, disabled: false, credits: 5 },
    { paused: false, disabled: false, credits: 0 },
    { paused: true, disabled: false, credits: 0 },
    { paused: false, disabled: true, credits: null },
  ];
  assert.deepEqual(
    computeWorkbuddyHealth(accounts, true, false, bridge),
    computeWorkbuddyHealth(accounts, true, false),
  );
  count++;
  for (const ttl of [undefined, null, 'bad', -1, 0, 120, '3600']) {
    assert.equal(computeWorkbuddyTokenExpiry(ttl, 5000, bridge), computeWorkbuddyTokenExpiry(ttl, 5000));
    count++;
  }
  for (const strategy of ['weighted', 'round_robin', 'sequential', 'other']) {
    for (const previous of ['weighted', 'sequential']) {
      assert.deepEqual(
        validateWorkbuddySchedule(strategy, previous, 'weighted', bridge),
        validateWorkbuddySchedule(strategy, previous, 'weighted'),
      );
      count++;
    }
  }
  return count;
}
