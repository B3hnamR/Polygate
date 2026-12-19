import { strict as assert } from 'node:assert';
import {
  normalizeQwenSourcesPolicy,
  parsePlaywrightProxyPolicy,
  qwenPageLooksRealPolicy,
  trustedVerificationLinkPolicy,
} from '../backend/providers/qwenwork/generator-policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

export function verifyQwenGeneratorPolicy(bridge: ProviderBridge) {
  let count = 0;

  for (const [source, sources] of [
    [undefined, undefined],
    ['warp', undefined],
    [undefined, ['pool', 'pool', 'warp']],
    ['bogus', undefined],
    [undefined, ['direct', 'bad']],
  ] as const) {
    assert.deepEqual(
      normalizeQwenSourcesPolicy(source, sources ? [...sources] : undefined, bridge),
      normalizeQwenSourcesPolicy(source, sources ? [...sources] : undefined),
    );
    count++;
  }

  const realBody = `${'x'.repeat(1500)}QwenWork`;
  for (const [status, ct, body] of [
    [200, 'text/html; charset=utf-8', realBody],
    [403, 'text/html', realBody],
    [200, 'application/json', realBody],
    [200, 'text/html', 'short qwenwork'],
  ] as const) {
    assert.equal(
      qwenPageLooksRealPolicy(status, ct, body, bridge),
      qwenPageLooksRealPolicy(status, ct, body),
    );
    count++;
  }

  for (const raw of [
    '',
    'socks5://127.0.0.1:1080',
    'socks5://u%201:p%40w@127.0.0.1:1080',
    'http://example.com',
    'not-a-url',
  ]) {
    assert.deepEqual(parsePlaywrightProxyPolicy(raw, bridge), parsePlaywrightProxyPolicy(raw));
    count++;
  }

  for (const raw of [
    'https://qwenwork.ai/verify?t=1',
    'https://auth.qwenwork.ai/verify?t=2',
    'http://qwenwork.ai/verify',
    'https://user:pass@qwenwork.ai/verify',
    'https://evilqwenwork.ai/verify',
    'not a url',
  ]) {
    assert.equal(
      trustedVerificationLinkPolicy(raw, bridge),
      trustedVerificationLinkPolicy(raw),
    );
    count++;
  }

  return count;
}
