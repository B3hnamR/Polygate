import { strict as assert } from 'node:assert';
import {
  buildFreebuffProbeSnapshot,
  projectFreebuffProbe,
} from '../backend/providers/freebuff/probe-state';
import type { ProviderBridge } from '../backend/providers/native-transform';
import type { FreebuffFreebucksSnapshot } from '../backend/types';

export function verifyFreebuffProbe(bridge: ProviderBridge) {
  let count = 0;
  const previousSnapshots: Array<FreebuffFreebucksSnapshot | undefined> = [
    undefined,
    { wallet: { balance: 12, monthlyBonus: 4 }, prices: { fixture: 1 } },
  ];

  const cookiePayloads = [
    {},
    { status: 'active', accessTier: 'free', countryCode: 'US' },
    {
      status: 'ok',
      countryBlockReason: 'Blocked in region',
      freebucks: { daily: { limit: '20', spent: 5 }, balance: 0 },
      subscription: { currentTier: { id: 'plus', displayName: 'Plus' } },
      token: 'secret-token',
      email: 'user@example.test',
    },
    {
      status: 123,
      accessTier: 42,
      countryCode: null,
      freebucks: { wallet: { balance: 3, monthlyBonus: 1 } },
      subscription: { status: 'active', active: false, tierId: 'tier-a' },
    },
  ];

  const bearerPayloads: Array<{
    sess: any;
    streak?: any;
    cloudTurns?: any;
  }> = [
    { sess: {} },
    {
      sess: {
        status: 'active',
        instance_id: 'private-instance',
        expires_at: '2030-01-01T00:00:00Z',
        access_tier: 'pro',
        country_code: 'DE',
        freebucks: { daily: { limit: 100, spent: 25, resetAt: 'tomorrow' } },
        subscription: { status: 'active', tierId: 'pro', displayName: 'Pro' },
        token: 'cb_pat_secret',
      },
      streak: {
        streak: 7,
        todayUsed: true,
        todayCredited: false,
        freebucksDailyBonus: 10,
        nextResetAt: '2030-01-02T00:00:00Z',
        timeZone: 'UTC',
      },
      cloudTurns: { cloudTurns: true, arm: 'treatment' },
    },
    {
      sess: {
        status: ' Country_Blocked ',
        instanceId: 'other-instance',
        expiresAt: '2020-01-01T00:00:00Z',
        message: 'sensitive upstream error',
      },
      streak: { streak: '7', todayUsed: true },
      cloudTurns: { cloudTurns: 'yes', arm: 'bad' },
    },
    {
      sess: { status: 'DISABLED', error: 'account disabled' },
      streak: { streak: 0, todayUsed: 0 },
      cloudTurns: { cloudTurns: false, arm: 123 },
    },
    {
      sess: { status: 'banned', expiresAt: 12345 },
      streak: null,
      cloudTurns: null,
    },
  ];

  for (const previous of previousSnapshots) {
    for (const fb of cookiePayloads) {
      const now = 1_700_000_000_000 + count * 1000;
      const snapshot = buildFreebuffProbeSnapshot('cookie', previous, fb, now);
      const expected = projectFreebuffProbe(snapshot);
      const actual = projectFreebuffProbe(snapshot, bridge);
      assert.deepEqual(actual, expected);
      count++;
    }
    for (const entry of bearerPayloads) {
      const now = 1_700_000_100_000 + count * 1000;
      const snapshot = buildFreebuffProbeSnapshot('bearer', previous, entry.sess, now, {
        streak: entry.streak,
        cloudTurns: entry.cloudTurns,
      });
      const expected = projectFreebuffProbe(snapshot);
      const actual = projectFreebuffProbe(snapshot, bridge);
      assert.deepEqual(actual, expected);
      count++;
    }
  }
  return count;
}
