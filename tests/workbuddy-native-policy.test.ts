import { describe, expect, test } from 'bun:test';
import { verifyWorkbuddyPolicy } from '../scripts/workbuddy-policy-contract';
import {
  computeWorkbuddyHealth,
  computeWorkbuddyTokenExpiry,
  decideWorkbuddyFailure,
  validateWorkbuddySchedule,
} from '../backend/providers/workbuddy/policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

function referenceBridge(): ProviderBridge {
  return (input, out) => {
    const req = JSON.parse(input.toString());
    for (const key of ['token', 'refresh', 'uid', 'name']) expect(req).not.toHaveProperty(key);
    let result: any;
    switch (req.op) {
      case 'http_failure':
        result = decideWorkbuddyFailure(req);
        break;
      case 'health':
        result = computeWorkbuddyHealth(req.accounts, req.cn, req.global);
        break;
      case 'token_expires':
        result = { expires: computeWorkbuddyTokenExpiry(req.expiresIn, req.now) };
        break;
      case 'save_schedule':
        result = validateWorkbuddySchedule(req.strategy, req.previous, req.current);
        break;
      default:
        throw new Error(`Unknown op: ${req.op}`);
    }
    return out.write(JSON.stringify(result));
  };
}

describe('WorkBuddy native policy', () => {
  test('matches TS reference across failure, health, TTL, and schedule contracts', () => {
    expect(verifyWorkbuddyPolicy(referenceBridge())).toBe(144);
  });

  test('rejects invalid native replies', () => {
    expect(() =>
      decideWorkbuddyFailure(
        { status: 401, hasRefresh: true, retriedAuth: false, hasNext: true, aborted: false },
        (_, out) => out.write(JSON.stringify({ clearExpiry: 'yes', refreshAuth: true, disableAccount: false, rotate: false })),
      ),
    ).toThrow('Invalid native WorkBuddy policy result.');
    expect(() =>
      validateWorkbuddySchedule('weighted', 'weighted', 'weighted', (_, out) =>
        out.write(JSON.stringify({ ok: true, status: 200, strategy: 'bogus' })),
      ),
    ).toThrow('Invalid native WorkBuddy policy result.');
  });
});
