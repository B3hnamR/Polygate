import { strict as assert } from 'node:assert';
import {
  chatBodyFallbackPolicy,
  effectiveContextPolicy,
  fingerprintPolicy,
  isDesktopShape400Policy,
  normalizeProofPolicy,
  validCallNoncePolicy,
  validHostIdPolicy,
} from '../backend/providers/deepai/identity-policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

export function verifyDeepaiIdentity(bridge: ProviderBridge) {
  let count = 0;
  for (const raw of ['', '   ', 'ABC', 'machine-id-123']) {
    assert.equal(fingerprintPolicy(raw, bridge), fingerprintPolicy(raw));
    count++;
  }
  for (const raw of [
    '',
    '00000000-0000-0000-0000-000000000000',
    'ffffffff-ffff-ffff-ffff-ffffffffffff',
    '03000200-0400-0500-0006-000700080009',
    '00000000000000000000000000000000',
    '  ABCD-1234 ',
  ]) {
    assert.equal(validHostIdPolicy(raw, bridge), validHostIdPolicy(raw));
    count++;
  }
  for (const raw of ['', 'short', '  ' + 'A'.repeat(24), 'f'.repeat(64), 'z'.repeat(32), 'a'.repeat(65)]) {
    assert.equal(normalizeProofPolicy(raw, bridge), normalizeProofPolicy(raw));
    count++;
  }
  for (const nonce of ['', 'a'.repeat(31), 'a'.repeat(32), 'A'.repeat(32), 'g'.repeat(32)]) {
    assert.equal(validCallNoncePolicy(nonce, bridge), validCallNoncePolicy(nonce));
    count++;
  }
  for (const [modelId, rawContext] of [
    ['mimo-2.6-flash', 200000],
    ['deepai/mimo-2.6-flash', 0],
    ['glyph-cluster', 300000],
    ['other', 100000],
    ['other', 0],
  ] as const) {
    assert.equal(
      effectiveContextPolicy(modelId, rawContext, bridge),
      effectiveContextPolicy(modelId, rawContext),
    );
    count++;
  }
  for (const input of [
    { status: 400, bodyText: 'bad', parsedCode: 'invalid_request_error' },
    { status: 400, bodyText: 'not one deepai code sends' },
    { status: 400, bodyText: 'This request cannot be accepted' },
    { status: 400, bodyText: 'other error' },
    { status: 500, bodyText: 'not one deepai code sends' },
  ]) {
    assert.equal(isDesktopShape400Policy(input, bridge), isDesktopShape400Policy(input));
    count++;
  }
  for (const payload of [
    { model: 'm1', messages: [], extra: 1 },
    { model: 'm1', messages: [{ role: 'user', content: 'hi' }], extra: 1, stream: false },
    {
      model: 'm1',
      messages: [{ role: 'developer', content: 'sys' }, { role: 'user', content: 'hi' }],
      temperature: 0.2,
    },
  ]) {
    assert.deepEqual(
      chatBodyFallbackPolicy(payload, 'default sys', bridge),
      chatBodyFallbackPolicy(payload, 'default sys'),
    );
    count++;
  }
  return count;
}
