import { describe, expect, test } from 'bun:test';
import { verifyOpencodeBridgePolicy } from '../scripts/opencode-bridge-policy-contract';
import {
  checkClientHelloBaselinePolicy,
  displayBridgeProxyHostPolicy,
  effectiveMaxTokensPolicy,
  parseBridgeProxyUrlPolicy,
  parseClientHelloPolicy,
} from '../backend/providers/opencode/bridge-policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

function referenceBridge(): ProviderBridge {
  return (input, out) => {
    const req = JSON.parse(input.toString());
    let result: any;
    switch (req.op) {
      case 'parse_client_hello':
        result = parseClientHelloPolicy(Buffer.from(req.hex, 'hex'));
        break;
      case 'check_baseline': {
        const res = checkClientHelloBaselinePolicy(Buffer.from(req.hex, 'hex'));
        result = res.ok
          ? {
              ok: true,
              matches: res.matches,
              matches_ciphers: res.matchesCiphers,
              matches_extensions: res.matchesExtensions,
            }
          : res;
        break;
      }
      case 'effective_max_tokens':
        result = {
          tokens: effectiveMaxTokensPolicy(
            req.requested,
            req.is_reasoning,
            req.reasoning_effort ?? undefined,
            req.model_max_output ?? undefined,
          ),
        };
        break;
      case 'parse_proxy_url':
        result = parseBridgeProxyUrlPolicy(req.raw);
        break;
      case 'display_proxy_host':
        result = { host: displayBridgeProxyHostPolicy(req.url) };
        break;
      default:
        throw new Error(`Unknown op: ${req.op}`);
    }
    const encoded = Buffer.from(JSON.stringify(result), 'utf8');
    if (encoded.length > out.length) return -encoded.length;
    return encoded.copy(out);
  };
}

describe('OpenCode native bridge policy', () => {
  test('matches vendored bridge reference across ClientHello parsing, baseline, token budgets and proxies', () => {
    expect(verifyOpencodeBridgePolicy(referenceBridge())).toBe(26);
  });

  test('rejects invalid native replies', () => {
    expect(() =>
      effectiveMaxTokensPolicy(100, false, undefined, undefined, (_, out) =>
        out.write(JSON.stringify({ tokens: '100' })),
      ),
    ).toThrow('Invalid native OpenCode bridge policy result.');
  });
});
