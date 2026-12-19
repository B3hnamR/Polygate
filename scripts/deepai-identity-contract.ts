import { strict as assert } from 'node:assert';
import {
  fingerprintPolicy,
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
  return count;
}
