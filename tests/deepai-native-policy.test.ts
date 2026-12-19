import { describe, expect, test } from 'bun:test';
import { verifyDeepaiPolicy } from '../scripts/deepai-policy-contract';
import {
  accountDegradedPolicy,
  accountReadyPolicy,
  classifyUpstreamPolicy,
  hasQuotaPolicy,
  isTransientErrorPolicy,
  noAccountPolicy,
  retryAfterMsPolicy,
  sameAccountRetryablePolicy,
} from '../backend/providers/deepai/policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

function referenceBridge(): ProviderBridge {
  return (input, out) => {
    const req = JSON.parse(input.toString());
    for (const key of ['apiKey', 'token', 'email', 'bodyText', 'message']) {
      expect(req).not.toHaveProperty(key);
    }
    let result: any;
    switch (req.op) {
      case 'classify_upstream':
        result = { action: classifyUpstreamPolicy(req) };
        break;
      case 'is_transient':
        result = { transient: isTransientErrorPolicy(req) };
        break;
      case 'same_account_retryable':
        result = { retryable: sameAccountRetryablePolicy(req.status) };
        break;
      case 'retry_after_ms':
        result = { ms: retryAfterMsPolicy(req.seconds, req.fallbackMs) };
        break;
      case 'account_ready':
        result = { ready: accountReadyPolicy(req) };
        break;
      case 'account_degraded':
        result = { degraded: accountDegradedPolicy(req) };
        break;
      case 'has_quota':
        result = { hasQuota: hasQuotaPolicy(req) };
        break;
      case 'no_account':
        result = noAccountPolicy(req);
        break;
      default:
        throw new Error(`Unknown op: ${req.op}`);
    }
    return out.write(JSON.stringify(result));
  };
}

describe('DeepAI native policy', () => {
  test('matches TS reference across upstream errors, retries, readiness, quota, and empty-pool cases', () => {
    expect(verifyDeepaiPolicy(referenceBridge())).toBeGreaterThan(1000);
  });

  test('rejects malformed native policy replies', () => {
    expect(() =>
      classifyUpstreamPolicy(
        { status: 500, code: '', dailyQuota: false, desktopShape400: false, isChatCompletions: true },
        (_, out) => out.write(JSON.stringify({ action: 'invalid' })),
      ),
    ).toThrow('Invalid native DeepAI policy result.');
    expect(() =>
      noAccountPolicy(
        { totalAccounts: 0, inGroup: [], requireQuota: false, now: 100 },
        (_, out) => out.write(JSON.stringify({ reason: 'unknown', status: 503, type: 'x' })),
      ),
    ).toThrow('Invalid native DeepAI policy result.');
  });
});
