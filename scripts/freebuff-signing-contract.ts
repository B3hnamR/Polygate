import { strict as assert } from 'node:assert';
import {
  bodySha256HexPolicy,
  recordShapePolicy,
  registerRetryMsPolicy,
  signaturePayloadPolicy,
  unknownKeyErrorPolicy,
} from '../backend/providers/freebuff/signing-policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

export function verifyFreebuffSigning(bridge: ProviderBridge) {
  let count = 0;
  for (const params of [
    {
      method: 'post',
      path: '/api/v1/chat/completions',
      timestampMs: 1700000000000,
      bodySha256: 'abc',
      fetchId: 'f1',
    },
    {
      method: 'get',
      path: '/api/v1/freebuff/models',
      timestampMs: 1700000000123,
      bodySha256: 'e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855',
      fetchId: null,
    },
  ]) {
    assert.equal(signaturePayloadPolicy(params, bridge), signaturePayloadPolicy(params));
    count++;
  }
  for (const code of [
    'device_key_unknown',
    'DEVICE-KEY-NOT_FOUND',
    'invalid_device_key',
    'device_key_unregistered',
    'rate_limited',
    'device_key_ok',
    null,
    undefined,
  ]) {
    assert.equal(unknownKeyErrorPolicy(code, bridge), unknownKeyErrorPolicy(code));
    count++;
  }
  for (const status of [404, 405, 500, 502, 429, 0]) {
    assert.equal(registerRetryMsPolicy(status, bridge), registerRetryMsPolicy(status));
    count++;
  }
  for (const shape of [
    {
      versionOk: true,
      hasPublicKey: true,
      hasPrivateKey: true,
      registrations: { s1: 'k1', s2: '', s3: 42 },
    },
    { versionOk: false, hasPublicKey: true, hasPrivateKey: true, registrations: { s1: 'k1' } },
    { versionOk: true, hasPublicKey: false, hasPrivateKey: true, registrations: null },
  ]) {
    assert.deepEqual(recordShapePolicy(shape, bridge), recordShapePolicy(shape));
    count++;
  }
  for (const text of ['', 'hello', '{"model":"freebuff"}']) {
    assert.equal(bodySha256HexPolicy(text, bridge), bodySha256HexPolicy(text));
    count++;
  }
  return count;
}
