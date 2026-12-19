import { describe, expect, test } from 'bun:test';
import { verifyZaiClaimsPolicy } from '../scripts/zai-claims-policy-contract';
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

function referenceBridge(): ProviderBridge {
  return (input, out) => {
    const req = JSON.parse(input.toString());
    let result: any;
    switch (req.op) {
      case 'is_start_plan_id':
        result = { ok: isStartPlanIdPolicy(req.plan_id, req.include_campaign) };
        break;
      case 'is_campaign_plan_name':
        result = { matched: isCampaignPlanNamePolicy(req.name) };
        break;
      case 'parse_daily_time':
        result = parseDailyTimePolicy(req.raw ?? undefined);
        break;
      case 'weekend_window':
        result = weekendWindowPolicy(req.now_ms, req.utc_offset_hours);
        break;
      case 'clamp_poll_interval_ms':
        result = { ms: clampPollIntervalMsPolicy(req.raw_sec ?? undefined) };
        break;
      case 'validate_captcha_data_url':
        result = validateCaptchaDataUrlPolicy(req.raw, req.label);
        break;
      case 'is_stale_card':
        result = { stale: isStaleCardPolicy(req.updated_at, req.now) };
        break;
      default:
        throw new Error(`Unknown op: ${req.op}`);
    }
    return out.write(JSON.stringify(result));
  };
}

describe('Z.ai native claims and captcha policy', () => {
  test('matches TS reference across plans, weekend windows and captcha validation', () => {
    expect(verifyZaiClaimsPolicy(referenceBridge())).toBe(28);
  });

  test('rejects invalid native replies', () => {
    expect(() =>
      isStartPlanIdPolicy('x', false, (_, out) => out.write(JSON.stringify({ ok: 'yes' }))),
    ).toThrow('Invalid native Z.ai claims policy result.');
  });
});
