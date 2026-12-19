import { describe, expect, test } from 'bun:test';
import { verifyQwenGeneratorPolicy } from '../scripts/qwenwork-generator-policy-contract';
import {
  normalizeQwenSourcesPolicy,
  parsePlaywrightProxyPolicy,
  qwenPageLooksRealPolicy,
  trustedVerificationLinkPolicy,
} from '../backend/providers/qwenwork/generator-policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

function referenceBridge(): ProviderBridge {
  return (input, out) => {
    const req = JSON.parse(input.toString());
    let result: any;
    switch (req.op) {
      case 'normalize_sources':
        result = normalizeQwenSourcesPolicy(req.source ?? undefined, req.sources ?? undefined);
        break;
      case 'page_looks_real':
        result = { real: qwenPageLooksRealPolicy(req.status, req.content_type, req.body) };
        break;
      case 'playwright_proxy': {
        const res = parsePlaywrightProxyPolicy(req.raw);
        result = res.ok ? { ok: true, proxy: res.proxy ?? null } : res;
        break;
      }
      case 'trusted_verification_link':
        result = { url: trustedVerificationLinkPolicy(req.raw) };
        break;
      default:
        throw new Error(`Unknown op: ${req.op}`);
    }
    const encoded = Buffer.from(JSON.stringify(result), 'utf8');
    if (encoded.length > out.length) return -encoded.length;
    return encoded.copy(out);
  };
}

describe('QwenWork native generator policy', () => {
  test('matches TS reference across sources, page checks, proxy parsing and link trust', () => {
    expect(verifyQwenGeneratorPolicy(referenceBridge())).toBe(20);
  });

  test('rejects invalid native replies', () => {
    expect(() =>
      qwenPageLooksRealPolicy(200, 'text/html', '', (_, out) =>
        out.write(JSON.stringify({ real: 'yes' })),
      ),
    ).toThrow('Invalid native QwenWork generator policy result.');
  });
});
