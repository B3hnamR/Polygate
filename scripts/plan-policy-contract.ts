import { strict as assert } from 'node:assert';
import {
  autoOrderIndicesPolicy,
  keyProblemPolicy,
  lacksPolicy,
  refusesImagesPolicy,
} from '../backend/plan-policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

export function verifyPlanPolicy(bridge: ProviderBridge) {
  let count = 0;
  for (const status of [200, 400, 404, 422, 500]) {
    for (const msg of [
      'This model does not support vision',
      'No endpoints found that support image input',
      'Unsupported image/webp format',
      'plain error',
    ]) {
      assert.equal(refusesImagesPolicy(status, msg, bridge), refusesImagesPolicy(status, msg));
      count++;
    }
  }
  for (const needsTools of [false, true]) {
    for (const needsImages of [false, true]) {
      for (const needsTokens of [0, 500, 9000]) {
        const input = {
          needsTools,
          needsImages,
          needsTokens,
          modelTools: false,
          modelImages: false,
          modelContext: 4000,
        };
        assert.equal(lacksPolicy(input, bridge), lacksPolicy(input));
        count++;
      }
    }
  }
  const now = 10_000;
  for (const enabled of [false, true]) {
    for (const expiresAt of [null, now - 1, now + 1000]) {
      for (const budget of [null, 100]) {
        for (const used of [0, 100]) {
          const input = { enabled, expiresAt, budget, used, now };
          assert.equal(keyProblemPolicy(input, bridge), keyProblemPolicy(input));
          count++;
        }
      }
    }
  }
  const candidates = [
    { reasoning: false, score: 50, latency: 0 },
    { reasoning: true, score: 60, latency: 250 },
    { reasoning: false, score: 75, latency: 100 },
  ];
  for (const requested of ['auto', 'auto:smart', 'auto:fast']) {
    assert.deepEqual(
      autoOrderIndicesPolicy(requested, candidates, bridge),
      autoOrderIndicesPolicy(requested, candidates),
    );
    count++;
  }
  return count;
}
