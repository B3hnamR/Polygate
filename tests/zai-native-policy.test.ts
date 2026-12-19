import { describe, expect, test } from 'bun:test';
import { verifyZaiPolicy } from '../scripts/zai-policy-contract';
import {
  accountPoolStatePolicy,
  isModelCappedPolicy,
  isModelEligiblePolicy,
  isPlanActivePolicy,
  isPlanLostPolicy,
  isQuotaCapPolicy,
  isTrulyDeadPolicy,
} from '../backend/providers/zai/policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

function referenceBridge(): ProviderBridge {
  return (input, out) => {
    const req = JSON.parse(input.toString());
    for (const key of ['token', 'password', 'email', 'id', 'problem', 'message']) {
      expect(req).not.toHaveProperty(key);
    }
    let result: any;
    switch (req.op) {
      case 'is_quota_cap':
        result = { quotaCap: isQuotaCapPolicy(req.code) };
        break;
      case 'plan_active':
        result = { active: isPlanActivePolicy(req.plans, req.now) };
        break;
      case 'model_eligible':
        result = { eligible: isModelEligiblePolicy(req.plans, req.hasQuotas, req.quota, req.now) };
        break;
      case 'model_capped':
        result = { capped: isModelCappedPolicy(req.blocked, req.exhaustedUntil, req.capReleaseAt, req.now) };
        break;
      case 'plan_lost':
        result = { planLost: isPlanLostPolicy(req) };
        break;
      case 'truly_dead':
        result = { dead: isTrulyDeadPolicy(req) };
        break;
      case 'pool_state':
        result = { state: accountPoolStatePolicy(req) };
        break;
      default:
        throw new Error(`Unknown op: ${req.op}`);
    }
    return out.write(JSON.stringify(result));
  };
}

describe('Z.ai native pool policy', () => {
  test('matches TS reference across plan, eligibility, cap, death, and state matrices', () => {
    expect(verifyZaiPolicy(referenceBridge())).toBe(269);
  });

  test('rejects invalid native pool state replies', () => {
    expect(() =>
      accountPoolStatePolicy(
        {
          suspended: false,
          enabled: true,
          problemKind: 'none',
          expiresAt: null,
          plans: [],
          planLost: false,
          quotas: [],
          cooldownUntil: null,
          suspendedUntil: null,
          now: 1000,
        },
        (_, out) => out.write(JSON.stringify({ state: 'unknown' })),
      ),
    ).toThrow('Invalid native Z.ai policy result.');
  });
});
