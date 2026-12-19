import { describe, expect, test } from 'bun:test';
import { verifyDeepaiProxyPolicy } from '../scripts/deepai-proxy-policy-contract';
import {
  classifyCleanRoutePolicy,
  isNonProxyErrorPolicy,
  isValidStoredProxyPolicy,
  parseHttpHeadPolicy,
  sortCleanProxyIndicesPolicy,
} from '../backend/providers/deepai/proxy-policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

function referenceBridge(): ProviderBridge {
  return (input, out) => {
    const req = JSON.parse(input.toString());
    let result: any;
    switch (req.op) {
      case 'is_valid_stored':
        result = {
          valid: isValidStoredProxyPolicy({
            url: req.has_url ? 'u' : undefined,
            proxy: req.has_proxy ? 'p' : undefined,
            proto: req.proto,
            host: req.has_host ? 'h' : undefined,
            port: req.port,
            latencyMs: req.latency ?? undefined,
          }),
        };
        break;
      case 'sort_clean':
        result = { indices: sortCleanProxyIndicesPolicy(req.rows) };
        break;
      case 'is_non_proxy_error':
        result = { matched: isNonProxyErrorPolicy(req.status, req.looks_html) };
        break;
      case 'classify_clean_route': {
        const res = classifyCleanRoutePolicy(req.status, req.body, req.looks_html);
        result = { outcome: res.outcome, reason: res.reason ?? null };
        break;
      }
      case 'parse_http_head': {
        const res = parseHttpHeadPolicy(req.head_text);
        result = { status: res.status, content_type: res.contentType, chunked: res.chunked };
        break;
      }
      default:
        throw new Error(`Unknown op: ${req.op}`);
    }
    return out.write(JSON.stringify(result));
  };
}

describe('DeepAI native proxy policy', () => {
  test('matches TS reference across proxy validation, sorting, classification and HTTP head parsing', () => {
    expect(verifyDeepaiProxyPolicy(referenceBridge())).toBe(25);
  });

  test('rejects invalid native replies', () => {
    expect(() =>
      classifyCleanRoutePolicy(200, '{}', false, (_, out) =>
        out.write(JSON.stringify({ outcome: 'bogus', reason: null })),
      ),
    ).toThrow('Invalid native DeepAI proxy policy result.');
  });
});
