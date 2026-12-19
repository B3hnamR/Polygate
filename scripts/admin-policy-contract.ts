import { strict as assert } from 'node:assert';
import {
  boundedAdminPolicy,
  checkProviderPrefixPolicy,
  sameServerAdminPolicy,
  validateAdminUrlPolicy,
  validateChosenRoutesPolicy,
} from '../backend/admin-policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

export function verifyAdminPolicy(bridge: ProviderBridge) {
  let count = 0;

  for (const [val, lo, hi] of [
    [5, 1, 10],
    ['7.9', 1, 10],
    ['', 1, 10],
    [0, 1, 10],
    [11, 1, 10],
    ['abc', 1, 10],
  ] as const) {
    assert.deepEqual(boundedAdminPolicy(val, lo, hi, bridge), boundedAdminPolicy(val, lo, hi));
    count++;
  }

  for (const [a, b] of [
    ['https://api.example.com/v1', 'https://api.example.com/v2'],
    ['https://api.example.com', 'https://other.example.com'],
    ['not-a-url', 'not-a-url'],
  ] as const) {
    assert.equal(sameServerAdminPolicy(a, b, bridge), sameServerAdminPolicy(a, b));
    count++;
  }

  for (const [raw, schemes] of [
    ['https://api.example.com/', ['http:', 'https:']],
    ['ftp://api.example.com', ['http:', 'https:']],
    ['missing-scheme', ['http:', 'https:']],
  ] as const) {
    assert.deepEqual(
      validateAdminUrlPolicy(raw, [...schemes], bridge),
      validateAdminUrlPolicy(raw, [...schemes]),
    );
    count++;
  }

  for (const [typed, name, existing] of [
    ['my-api', 'Ignored', []],
    ['BAD_PREFIX', 'Ignored', []],
    ['zai', 'Z', []],
    ['dup', 'D', ['dup']],
    ['', 'My Custom API!', []],
    ['', 'zai', []],
    ['', '!!!', []],
  ] as const) {
    assert.deepEqual(
      checkProviderPrefixPolicy(typed, name, [...existing], bridge),
      checkProviderPrefixPolicy(typed, name, [...existing]),
    );
    count++;
  }

  const knownRoutes = [
    { id: 'direct', ephemeral: false, only: null, steady: true },
    { id: 'relay-k', ephemeral: false, only: 'kilo', steady: false },
    { id: 'tmp', ephemeral: true, only: null, steady: false },
  ];
  for (const input of [
    { kind: 'openai', ids: [], spread: false, backups: false, paused: [], zaiSteadyOnly: false, knownRoutes },
    { kind: 'zai', ids: ['direct'], spread: false, backups: false, paused: [], zaiSteadyOnly: true, knownRoutes },
    { kind: 'zai', ids: ['direct', 'relay-k'], spread: false, backups: false, paused: [], zaiSteadyOnly: true, knownRoutes },
    { kind: 'zai', ids: ['relay-k'], spread: false, backups: false, paused: [], zaiSteadyOnly: true, knownRoutes },
    { kind: 'free', ids: ['relay-k'], spread: false, backups: true, paused: [], zaiSteadyOnly: false, knownRoutes },
    { kind: 'zai', ids: ['relay-k', 'relay-k'], spread: true, backups: true, paused: ['relay-k', 'ghost'], zaiSteadyOnly: false, knownRoutes },
    { kind: 'kilo', ids: ['tmp'], spread: false, backups: true, paused: [], zaiSteadyOnly: false, knownRoutes },
  ]) {
    assert.deepEqual(
      validateChosenRoutesPolicy(input, bridge),
      validateChosenRoutesPolicy(input),
    );
    count++;
  }

  return count;
}
