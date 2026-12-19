import { describe, expect, test } from 'bun:test';
import { verifyDeepaiIdentity } from '../scripts/deepai-identity-contract';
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

function referenceBridge(): ProviderBridge {
  return (input, out) => {
    const req = JSON.parse(input.toString());
    let result: any;
    switch (req.op) {
      case 'fingerprint':
        result = { fingerprint: fingerprintPolicy(req.raw_id) };
        break;
      case 'valid_host_id':
        result = { id: validHostIdPolicy(req.raw) };
        break;
      case 'normalize_proof':
        result = { value: normalizeProofPolicy(req.raw) };
        break;
      case 'valid_call_nonce':
        result = { valid: validCallNoncePolicy(req.nonce) };
        break;
      case 'effective_context':
        result = { context: effectiveContextPolicy(req.model_id, req.raw_context) };
        break;
      case 'is_desktop_shape400':
        result = {
          matched: isDesktopShape400Policy({
            status: req.status,
            bodyText: req.body_text,
            parsedCode: req.parsed_code ?? undefined,
          }),
        };
        break;
      case 'chat_body_fallback':
        result = { payload: chatBodyFallbackPolicy(req.payload, req.prompt) };
        break;
      default:
        throw new Error(`Unknown op: ${req.op}`);
    }
    return out.write(JSON.stringify(result));
  };
}

describe('DeepAI native identity policy', () => {
  test('matches TS reference across fingerprinting, placeholders, proofs and nonces', () => {
    expect(verifyDeepaiIdentity(referenceBridge())).toBe(34);
  });

  test('rejects invalid native replies', () => {
    expect(() =>
      fingerprintPolicy('abc', (_, out) => out.write(JSON.stringify({ fingerprint: 123 }))),
    ).toThrow('Invalid native DeepAI identity result.');
  });
});
