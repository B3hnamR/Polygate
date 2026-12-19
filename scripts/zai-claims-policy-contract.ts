import { strict as assert } from 'node:assert';
import {
  clampPollIntervalMsPolicy,
  isCampaignPlanNamePolicy,
  isStaleCardPolicy,
  isStartPlanIdPolicy,
  parseDailyTimePolicy,
  validateCaptchaDataUrlPolicy,
  weekendWindowPolicy,
} from '../backend/providers/zai/claims-policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

export function verifyZaiClaimsPolicy(bridge: ProviderBridge) {
  let count = 0;
  for (const [id, inc] of [
    ['zcode-v3-start-plan-free', false],
    ['zcode-v3-start-plan-1024', false],
    ['zcode-v3-start-plan-1024', true],
    ['other', true],
  ] as const) {
    assert.equal(isStartPlanIdPolicy(id, inc, bridge), isStartPlanIdPolicy(id, inc));
    count++;
  }
  for (const name of ['ZCODE GLOBAL BUILD', '  zcode   weekend build ', 'other']) {
    assert.equal(isCampaignPlanNamePolicy(name, bridge), isCampaignPlanNamePolicy(name));
    count++;
  }
  for (const raw of ['9:05', '19:02', '25:00', 'bad', undefined]) {
    assert.deepEqual(parseDailyTimePolicy(raw, bridge), parseDailyTimePolicy(raw));
    count++;
  }
  for (const [nowMs, offset] of [
    [0, 0],
    [2 * 86_400_000, 0],
    [4 * 86_400_000 - 1, 0],
    [1_700_000_000_000, 8],
  ] as const) {
    assert.deepEqual(
      weekendWindowPolicy(nowMs, offset, bridge),
      weekendWindowPolicy(nowMs, offset),
    );
    count++;
  }
  for (const sec of [undefined, 0, -5, 1.9, 10, 99.9]) {
    assert.equal(clampPollIntervalMsPolicy(sec, bridge), clampPollIntervalMsPolicy(sec));
    count++;
  }
  for (const [raw, label] of [
    ['data:image/jpg;base64,AA==', 'bg'],
    ['data:image/png;base64,AAA=', 'piece'],
    ['data:image/gif;base64,AA==', 'bg'],
    ['data:image/png;base64,A===', 'bg'],
  ] as const) {
    assert.deepEqual(
      validateCaptchaDataUrlPolicy(raw, label, bridge),
      validateCaptchaDataUrlPolicy(raw, label),
    );
    count++;
  }
  for (const [updatedAt, now] of [
    [0, 600_000],
    [0, 600_001],
  ] as const) {
    assert.equal(isStaleCardPolicy(updatedAt, now, bridge), isStaleCardPolicy(updatedAt, now));
    count++;
  }
  return count;
}
