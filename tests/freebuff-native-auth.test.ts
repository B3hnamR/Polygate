import { describe, expect, test } from 'bun:test';
import { verifyFreebuffAuth } from '../scripts/freebuff-auth-contract';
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

function referenceBridge(): ProviderBridge {
  return (input, out) => {
    const req = JSON.parse(input.toString());
    if (req.op !== 'auth') throw new Error(`Unknown op: ${req.op}`);
    const cmd = req.command;
    let result: any;
    switch (cmd.op) {
      case 'loopback_port':
        result = { port: loopbackPortPolicy(cmd.value) };
        break;
      case 'is_challenge':
        result = { valid: isChallengePolicy(cmd.value) };
        break;
      case 'bind_proof':
        result = { proof: bindProofPolicy(cmd.fingerprint_hash, cmd.challenge) };
        break;
      case 'verify_bind_proof':
        result = { valid: verifyBindProofPolicy(cmd.fingerprint_hash, cmd.challenge, cmd.proof) };
        break;
      case 'confirm_redirect':
        result = confirmRedirectPolicy(cmd.hosted_login_url, cmd.fingerprint_hash, cmd.challenge);
        break;
      case 'is_own_loopback_host':
        result = { ok: isOwnLoopbackHostPolicy(cmd.host, cmd.port) };
        break;
      case 'with_cli_flow_attribution':
        result = { url: withCliFlowAttributionPolicy(cmd.login_url, cmd.cli_flow_id) };
        break;
      default:
        throw new Error(`Unknown auth op: ${cmd.op}`);
    }
    const encoded = Buffer.from(JSON.stringify(result), 'utf8');
    if (encoded.length > out.length) return -encoded.length;
    return encoded.copy(out);
  };
}

describe('Freebuff native auth policy', () => {
  test('matches TS reference across ports, challenges, HMAC proofs and redirects', () => {
    expect(verifyFreebuffAuth(referenceBridge())).toBe(31);
  });

  test('rejects invalid native replies', () => {
    expect(() =>
      loopbackPortPolicy(8080, (_, out) => out.write(JSON.stringify({ port: '8080' }))),
    ).toThrow('Invalid native Freebuff auth policy result.');
  });
});
