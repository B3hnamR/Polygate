import { strict as assert } from 'node:assert';
import {
  adminActionPolicy,
  parseConsoleLinePolicy,
  parseLogQueryPolicy,
} from '../backend/logbook-policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

export function verifyLogbookPolicy(bridge: ProviderBridge) {
  let count = 0;
  for (const p of [
    '/admin/settings',
    '/admin/keys/delete',
    '/admin/updates/check',
    '/admin/signout-all',
    '/admin/unknown',
  ]) {
    assert.deepEqual(adminActionPolicy(p, bridge), adminActionPolicy(p));
    count++;
  }
  for (const line of [
    '{"polygateReady":true}',
    '[catalog] refreshed',
    '[opencode-free-bridge] ready',
    '[state] loaded',
    '[warp] connected',
    'plain message',
  ]) {
    assert.deepEqual(parseConsoleLinePolicy(line, bridge), parseConsoleLinePolicy(line));
    count++;
  }
  for (const q of [
    {
      level: 'WARN,bogus,info',
      source: 'WARP, models',
      q: '  timeout  ',
      from: '100.9',
      to: '0',
      before: null,
      after: 'bad',
      limit: '50',
    },
    {
      level: null,
      source: null,
      q: '',
      from: null,
      to: null,
      before: '12',
      after: '5',
      limit: '999',
    },
  ]) {
    assert.deepEqual(parseLogQueryPolicy(q, bridge), parseLogQueryPolicy(q));
    count++;
  }
  return count;
}
