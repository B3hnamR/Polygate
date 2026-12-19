import { strict as assert } from 'node:assert';
import {
  filterKiloCatalogPolicy,
  isKiloAddressLimitPolicy,
  kiloClampKeysPolicy,
  normalizeKiloStatusPolicy,
} from '../backend/providers/kilo/policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

export function verifyKiloPolicy(bridge: ProviderBridge) {
  let count = 0;
  const rows = [
    { id: 'chat-a', name: 'Chat A', isFree: true, contextLength: 8192, maxOutput: 2048, params: ['reasoning', 'tools'] },
    { id: 'chat-b', name: null, isFree: true, contextLength: 4096, maxOutput: 0, params: [] },
    { id: 'safety-guard', name: 'Guard', isFree: true, contextLength: 4096, maxOutput: 0, params: [] },
    { id: 'paid-x', name: 'Paid', isFree: false, contextLength: 8192, maxOutput: 0, params: [] },
  ];
  assert.deepEqual(filterKiloCatalogPolicy(rows, bridge), filterKiloCatalogPolicy(rows));
  count++;
  for (const status of [200, 400, 401, 429, 500]) {
    for (const msg of ['PROMOTION_MODEL_LIMIT_REACHED', 'PAID_MODEL_AUTH_REQUIRED', 'other']) {
      assert.equal(isKiloAddressLimitPolicy(status, msg, bridge), isKiloAddressLimitPolicy(status, msg));
      assert.equal(normalizeKiloStatusPolicy(status, msg, bridge), normalizeKiloStatusPolicy(status, msg));
      count += 2;
    }
  }
  for (const status of [200, 400, 429]) {
    for (const maxTokens of [null, 2048, 8192]) {
      const input = { status, maxTokens, maxCompletionTokens: 6000, maxOutputTokens: null };
      assert.deepEqual(kiloClampKeysPolicy(input, bridge), kiloClampKeysPolicy(input));
      count++;
    }
  }
  return count;
}
