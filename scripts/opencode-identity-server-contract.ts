import { strict as assert } from 'node:assert';
import {
  compareVersionsPolicy,
  isIpAbuseRejectionPolicy,
  isTrustedCatalogBaseUrlPolicy,
  isValidPricePolicy,
  parseVersionFloorPolicy,
  parseVersionsPolicy,
  selectVersionPolicy,
  sortVersionsPolicy,
  stableStringifyPolicy,
} from '../backend/providers/opencode/identity-policy';
import {
  buildIpThrottleHeadersPolicy,
  buildPlaceholderNotePolicy,
  getToolNamePolicy,
  isFreeTierCliGateErrorPolicy,
  isValidV2UserAgentPolicy,
  resolveIpThrottleStatusPolicy,
  withoutPlatformPolicy,
} from '../backend/providers/opencode/server-policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

export function verifyOpencodeIdentityPolicy(bridge: ProviderBridge) {
  let count = 0;
  for (const val of [null, 42, {rate: 0.000001}, {'😀':1,'\ue000':2}, [1e-7,1.25e-6,1e20,1e21,0.00000123456789123456], { b: 2, a: [3, { z: 1, y: 2 }] }]) {
    assert.equal(stableStringifyPolicy(val, bridge), stableStringifyPolicy(val));
    count++;
  }
  for (const list of [[], ['1.0.0','١.٢.٣'], ['1.9.0', 'bad', '2.1.3', '2.1.3', '2.0.0']]) {
    assert.deepEqual(sortVersionsPolicy(list, bridge), sortVersionsPolicy(list));
    count++;
  }
  assert.deepEqual(
    parseVersionsPolicy('<title>v١.٢.٣</title><title>v1.9.0</title><title>v2.6.3</title><title>v2.6.3</title>', bridge),
    parseVersionsPolicy('<title>v١.٢.٣</title><title>v1.9.0</title><title>v2.6.3</title><title>v2.6.3</title>'),
  );
  count++;
  for (const pinned of [undefined, '2', '1', '9']) {
    assert.equal(
      selectVersionPolicy(['2.6.3', '1.9.0'], pinned, bridge),
      selectVersionPolicy(['2.6.3', '1.9.0'], pinned),
    );
    count++;
  }
  for (const [a, b] of [
    ['2.6.3', '2.6.3'],
    ['2.1.0', '2.0.9'],
    ['1.9.0', '2.0.0'],
  ] as const) {
    assert.equal(compareVersionsPolicy(a, b, bridge), compareVersionsPolicy(a, b));
    count++;
  }
  for (const msg of ['OpenCode 2.6.0 or newer is required', 'no floor here']) {
    assert.equal(parseVersionFloorPolicy(msg, bridge), parseVersionFloorPolicy(msg));
    count++;
  }
  for (const url of [
    'https://opencode.ai/zen',
    'https://api.opencode.ai/v1',
    'https://evilopencode.ai/v1',
    'http://opencode.ai/v1',
  ]) {
    assert.equal(
      isTrustedCatalogBaseUrlPolicy(url, bridge),
      isTrustedCatalogBaseUrlPolicy(url),
    );
    count++;
  }
  for (const p of [0, '0.25', '', -1, null, 'abc','0x10','0b11','0O32','0x','-0x10','0b21','\ufeff0.25']) {
    assert.equal(isValidPricePolicy(p, bridge), isValidPricePolicy(p));
    count++;
  }
  for (const [status, msg] of [
    [403, 'Abusive traffic detected'],
    [403, 'normal block'],
    [429, 'abusive traffic'],
  ] as const) {
    assert.equal(isIpAbuseRejectionPolicy(status, msg, bridge), isIpAbuseRejectionPolicy(status, msg));
    count++;
  }
  return count;
}

export function verifyOpencodeServerPolicy(bridge: ProviderBridge) {
  let count = 0;
  for (const [status, errType, errMsg] of [
    [403, 'FreeTierError', ''],
    [426, '', ''],
    [403, '', 'only available in opencode'],
    [401, '', 'upgrade required'],
    [500, '', 'free tier'],
  ] as const) {
    assert.equal(
      isFreeTierCliGateErrorPolicy(status, errType, errMsg, bridge),
      isFreeTierCliGateErrorPolicy(status, errType, errMsg),
    );
    count++;
  }
  for (const ua of ['opencode/cli/2.6.3/win32', 'opencode/cli/1.9.0/win32', 'curl/8.0']) {
    assert.equal(isValidV2UserAgentPolicy(ua, bridge), isValidV2UserAgentPolicy(ua));
    count++;
  }
  for (const [status, msg, env] of [
    [403, 'limited', '429'],
    [403, 'limited', undefined],
    [403, '', '429'],
  ] as const) {
    assert.equal(
      resolveIpThrottleStatusPolicy(status, msg, env, bridge),
      resolveIpThrottleStatusPolicy(status, msg, env),
    );
    count++;
  }
  for (const [msg, ms, shapeOk, logId] of [
    ['', 30000, undefined, undefined],
    ['limited', 0, false, 'req-1'],
    ['limited', 1000.5, true, undefined],
    ['limited', 0.01, true, undefined],
    ['limited', -1, true, undefined],
    ['limited', 1500, true, undefined],
  ] as const) {
    assert.deepEqual(
      buildIpThrottleHeadersPolicy(msg, ms, shapeOk, logId, bridge),
      buildIpThrottleHeadersPolicy(msg, ms, shapeOk, logId),
    );
    count++;
  }
  for (const desc of [
    'Run shell. Commands run on Windows using pwsh. Safe.',
    'Commands run on Linux using bash.',
    'No platform line.',
    'Commands run on Windows using bash.exe. After',
    'Commands run on foo using a. Commands run on bar using b.',
  ]) {
    assert.equal(withoutPlatformPolicy(desc, bridge), withoutPlatformPolicy(desc));
    count++;
  }
  for (const names of [[], ['read'], ['read', 'glob']]) {
    assert.equal(buildPlaceholderNotePolicy(names, bridge), buildPlaceholderNotePolicy(names));
    count++;
  }
  for (const tool of [null, { name: '\ufeffread' }, {function:{name:'\u0085read\ufeff'}}, { name: ' read ' }, { function: { name: ' bash ' } }, {}]) {
    assert.equal(getToolNamePolicy(tool, bridge), getToolNamePolicy(tool));
    count++;
  }
  return count;
}
