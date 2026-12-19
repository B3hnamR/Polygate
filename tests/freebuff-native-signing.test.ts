import { describe, expect, test } from 'bun:test';
import { verifyFreebuffSigning } from '../scripts/freebuff-signing-contract';
import {
  bodySha256HexPolicy,
  recordShapePolicy,
  registerRetryMsPolicy,
  signaturePayloadPolicy,
  unknownKeyErrorPolicy,
} from '../backend/providers/freebuff/signing-policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

function referenceBridge(): ProviderBridge {
  return (input, out) => {
    const req = JSON.parse(input.toString());
    if (req.op !== 'signing') throw new Error(`Unexpected op: ${req.op}`);
    const cmd = req.command;
    let result: any;
    switch (cmd.op) {
      case 'signature_payload':
        result = {
          payload: signaturePayloadPolicy({
            method: cmd.method,
            path: cmd.path,
            timestampMs: cmd.timestamp_ms,
            bodySha256: cmd.body_sha256,
            fetchId: cmd.fetch_id,
          }),
        };
        break;
      case 'unknown_key_error':
        result = { unknown: unknownKeyErrorPolicy(cmd.code) };
        break;
      case 'register_retry_ms':
        result = { retry_ms: registerRetryMsPolicy(cmd.status) };
        break;
      case 'record_shape':
        result = recordShapePolicy({
          versionOk: cmd.version_ok,
          hasPublicKey: cmd.has_public_key,
          hasPrivateKey: cmd.has_private_key,
          registrations: cmd.registrations,
        });
        break;
      case 'body_sha256_hex':
        result = { sha256: bodySha256HexPolicy(cmd.text) };
        break;
      default:
        throw new Error(`Unknown signing op: ${cmd.op}`);
    }
    return out.write(JSON.stringify(result));
  };
}

describe('Freebuff native signing policy', () => {
  test('matches TS reference across payload, errors, retries, shapes and SHA-256', () => {
    expect(verifyFreebuffSigning(referenceBridge())).toBe(22);
  });

  test('rejects invalid native replies', () => {
    expect(() =>
      signaturePayloadPolicy(
        { method: 'GET', path: '/', timestampMs: 1, bodySha256: 'x', fetchId: null },
        (_, out) => out.write(JSON.stringify({ payload: 42 })),
      ),
    ).toThrow('Invalid native Freebuff signing policy result.');
  });
});
