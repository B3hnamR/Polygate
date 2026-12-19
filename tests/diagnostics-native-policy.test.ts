import { describe, expect, test } from 'bun:test';
import { verifyDiagnosticsPolicy } from '../scripts/diagnostics-policy-contract';
import {
  parseTracePolicy,
  requestHeaderKindPolicy,
  responseHeaderPlainPolicy,
} from '../backend/diagnostics-policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

function referenceBridge(): ProviderBridge {
  return (input, out) => {
    const req = JSON.parse(input.toString());
    let result: any;
    switch (req.op) {
      case 'request_header_kind':
        result = { kind: requestHeaderKindPolicy(req.name) };
        break;
      case 'response_header_plain':
        result = { plain: responseHeaderPlainPolicy(req.name) };
        break;
      case 'parse_trace':
        result = { info: parseTracePolicy(req.text) };
        break;
      default:
        throw new Error(`Unknown op: ${req.op}`);
    }
    return out.write(JSON.stringify(result));
  };
}

describe('Diagnostics native policy', () => {
  test('matches TS reference across header classification and trace parsing', () => {
    expect(verifyDiagnosticsPolicy(referenceBridge())).toBe(26);
  });

  test('rejects invalid native replies', () => {
    expect(() =>
      requestHeaderKindPolicy('authorization', (_, out) =>
        out.write(JSON.stringify({ kind: 'bogus' })),
      ),
    ).toThrow('Invalid native diagnostics policy result.');
  });
});
