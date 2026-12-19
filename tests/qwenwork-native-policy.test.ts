import { describe, expect, test } from 'bun:test';
import { verifyQwenPolicy } from '../scripts/qwenwork-policy-contract';
import {
  computeQwenHealth,
  decideQwenFailure,
  validateQwenOptionsPolicy,
} from '../backend/providers/qwenwork/policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

function referenceBridge(): ProviderBridge {
  return (input, out) => {
    const req = JSON.parse(input.toString());
    for (const key of ['token', 'refresh', 'uid', 'session', 'rawErr']) expect(req).not.toHaveProperty(key);
    let result: any;
    switch (req.op) {
      case 'validate_options':
        result = validateQwenOptionsPolicy(req);
        break;
      case 'http_failure':
        result = decideQwenFailure(req);
        break;
      case 'health':
        result = computeQwenHealth(req.accounts);
        break;
      default:
        throw new Error(`Unknown op: ${req.op}`);
    }
    return out.write(JSON.stringify(result));
  };
}

describe('QwenWork native policy', () => {
  test('matches TS reference across options, failure, cooldown, and health matrices', () => {
    expect(verifyQwenPolicy(referenceBridge())).toBe(346);
  });

  test('rejects invalid native replies', () => {
    expect(() =>
      validateQwenOptionsPolicy({}, (_, out) =>
        out.write(JSON.stringify({ ok: true, invalidKey: null, options: null })),
      ),
    ).toThrow('Invalid native QwenWork policy result.');
    expect(() =>
      decideQwenFailure(
        { status: 401, emptyBalance: false, hasRetried: false, hasNext: true, retryAfterSeconds: 0, failures: 0, rateSeconds: 30, balanceMinutes: 10, now: 1000 },
        (_, out) => out.write(JSON.stringify({ action: 'bogus', clearSession: true, nextFailures: 0, cooldownUntil: null })),
      ),
    ).toThrow('Invalid native QwenWork policy result.');
  });
});
