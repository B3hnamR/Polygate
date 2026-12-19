import { describe, expect, test } from 'bun:test';
import { verifyExitPolicy } from '../scripts/exit-policy-contract';
import {
  scopeOfKindPolicy,
  scopeOfUrlPolicy,
  splitVirtualExitPolicy,
} from '../backend/exit-group-policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

function referenceBridge(): ProviderBridge {
  return (input, out) => {
    const req = JSON.parse(input.toString());
    let result: any;
    switch (req.op) {
      case 'scope_of_url':
        result = { scope: scopeOfUrlPolicy(req.url) };
        break;
      case 'scope_of_kind':
        result = { scope: scopeOfKindPolicy(req.kind ?? undefined) };
        break;
      case 'split_virtual': {
        const split = splitVirtualExitPolicy(req.id);
        result = split ?? { group: null, region: null };
        break;
      }
      default:
        throw new Error(`Unknown op: ${req.op}`);
    }
    return out.write(JSON.stringify(result));
  };
}

describe('Exit group native policy', () => {
  test('matches TS reference across URL/kind scopes and virtual ID splits', () => {
    expect(verifyExitPolicy(referenceBridge())).toBe(21);
  });

  test('rejects invalid native replies', () => {
    expect(() =>
      scopeOfUrlPolicy('https://opencode.ai', (_, out) =>
        out.write(JSON.stringify({ scope: 'invalid' })),
      ),
    ).toThrow('Invalid native exit policy result.');
    expect(() =>
      splitVirtualExitPolicy('psiphon:us', (_, out) =>
        out.write(JSON.stringify({ group: '', region: 'us' })),
      ),
    ).toThrow('Invalid native exit policy result.');
  });
});
