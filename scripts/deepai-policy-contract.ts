import { strict as assert } from 'node:assert';
import {
  ERROR_STALE_MS,
  ZERO_QUOTA_STALE_MS,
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

export function verifyDeepaiPolicy(bridge: ProviderBridge) {
  let count = 0;

  for (const status of [200, 400, 401, 403, 408, 409, 425, 426, 429, 500, 502, 503, 504]) {
    assert.equal(sameAccountRetryablePolicy(status, bridge), sameAccountRetryablePolicy(status));
    count++;
    for (const code of [
      '',
      'email_unverified',
      'social_login_required',
      'machine_required',
      'lane_version_unsupported',
      'theos_exhausted',
      'session_busy',
      'check_in_refused',
      'invalid_request_error',
    ]) {
      for (const dailyQuota of [false, true]) {
        const ti = { status, code, dailyQuota };
        assert.equal(isTransientErrorPolicy(ti, bridge), isTransientErrorPolicy(ti));
        count++;
        for (const desktopShape400 of [false, true]) {
          for (const isChatCompletions of [false, true]) {
            const ci = { status, code, dailyQuota, desktopShape400, isChatCompletions };
            assert.equal(classifyUpstreamPolicy(ci, bridge), classifyUpstreamPolicy(ci));
            count++;
          }
        }
      }
    }
  }

  for (const seconds of [null, -5, 0, 1, 5, 30, 99]) {
    assert.equal(retryAfterMsPolicy(seconds, 2000, bridge), retryAfterMsPolicy(seconds, 2000));
    count++;
  }

  const now = 2_000_000_000;
  for (const present of [false, true]) {
    for (const enabled of [false, true]) {
      for (const status of ['ok', 'error', 'blocked']) {
        for (const quotaUntil of [null, now - 1, now + 1000]) {
          for (const lastErrAt of [null, 0, now - ERROR_STALE_MS + 1, now - ERROR_STALE_MS]) {
            const ri = { present, enabled, status, quotaUntil, lastErrAt, now };
            assert.equal(accountReadyPolicy(ri, bridge), accountReadyPolicy(ri));
            const di = { present, enabled, status, lastErrAt, now };
            assert.equal(accountDegradedPolicy(di, bridge), accountDegradedPolicy(di));
            count += 2;
          }
        }
      }
    }
  }

  for (const balance of [null, -1, 0, 5]) {
    for (const refreshMs of [null, now - 1, now + 1000]) {
      for (const checkedAt of [null, 0, now - ZERO_QUOTA_STALE_MS, now - ZERO_QUOTA_STALE_MS - 1]) {
        const qi = { present: true, theosEnabled: true, balance, refreshMs, checkedAt, now };
        assert.equal(hasQuotaPolicy(qi, bridge), hasQuotaPolicy(qi));
        count++;
      }
    }
  }

  const groups = [
    { totalAccounts: 0, inGroup: [], requireQuota: false, now },
    { totalAccounts: 1, inGroup: [], requireQuota: false, now },
    { totalAccounts: 1, inGroup: [{ enabled: false, blocked: false, quotaUntil: null }], requireQuota: false, now },
    { totalAccounts: 1, inGroup: [{ enabled: true, blocked: true, quotaUntil: null }], requireQuota: false, now },
    { totalAccounts: 1, inGroup: [{ enabled: true, blocked: false, quotaUntil: now + 1000 }], requireQuota: false, now },
    { totalAccounts: 1, inGroup: [{ enabled: true, blocked: false, quotaUntil: null }], requireQuota: true, now },
    { totalAccounts: 1, inGroup: [{ enabled: true, blocked: false, quotaUntil: null }], requireQuota: false, now },
  ];
  for (const g of groups) {
    assert.deepEqual(noAccountPolicy(g, bridge), noAccountPolicy(g));
    count++;
  }

  return count;
}
