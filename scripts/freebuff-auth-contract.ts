import { strict as assert } from 'node:assert';
import {
  bindProofPolicy,
  confirmRedirectPolicy,
  isChallengePolicy,
  isOwnLoopbackHostPolicy,
  loopbackPortPolicy,
  verifyBindProofPolicy,
  withCliFlowAttributionPolicy,
} from '../backend/providers/freebuff/auth-policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

export function verifyFreebuffAuth(bridge: ProviderBridge) {
  let count = 0;

  for (const val of [null, 1023, 1024, 45123, 65536, '8080', '08080', 'abc']) {
    assert.equal(loopbackPortPolicy(val, bridge), loopbackPortPolicy(val));
    count++;
  }

  const ch = 'A'.repeat(43);
  for (const val of [null, '', 'short', ch, 'B'.repeat(44), 'a!'.repeat(21) + 'a']) {
    assert.equal(isChallengePolicy(val, bridge), isChallengePolicy(val));
    count++;
  }

  const fp = 'synthetic-fingerprint-hash';
  const proof = bindProofPolicy(fp, ch);
  assert.equal(bindProofPolicy(fp, ch, bridge), proof);
  count++;

  for (const [f, c, p] of [
    [fp, ch, proof],
    ['wrong', ch, proof],
    [fp, 'short', proof],
    [fp, ch, 'bad'],
    ['', ch, proof],
  ] as const) {
    assert.equal(verifyBindProofPolicy(f, c, p, bridge), verifyBindProofPolicy(f, c, p));
    count++;
  }

  for (const url of ['https://codebuff.com/login#frag', 'https://codebuff.com/a?x=1&cli_bind=old', 'not-a-url']) {
    assert.deepEqual(
      confirmRedirectPolicy(url, fp, ch, bridge),
      confirmRedirectPolicy(url, fp, ch),
    );
    count++;
  }

  for (const [host, port] of [
    ['127.0.0.1:45123', 45123],
    ['localhost:45123', 45123],
    ['evil.example:45123', 45123],
    [null, 45123],
  ] as const) {
    assert.equal(isOwnLoopbackHostPolicy(host, port, bridge), isOwnLoopbackHostPolicy(host, port));
    count++;
  }

  for (const [url, flow] of [
    ['https://codebuff.com/login', 'flow-1'],
    ['https://codebuff.com/login?a=1&cli_flow=old', 'flow-2'],
    ['ftp://codebuff.com/login', 'flow-3'],
    ['bad-url', 'flow-4'],
  ] as const) {
    assert.equal(
      withCliFlowAttributionPolicy(url, flow, bridge),
      withCliFlowAttributionPolicy(url, flow),
    );
    count++;
  }

  return count;
}
