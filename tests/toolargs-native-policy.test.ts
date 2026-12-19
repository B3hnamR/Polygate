import { describe, expect, test } from 'bun:test';
import { verifyToolargsPolicy } from '../scripts/toolargs-policy-contract';
import { repairArgsPolicy } from '../backend/toolargs-policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

function referenceBridge(): ProviderBridge {
  return (input, out) => {
    const req = JSON.parse(input.toString());
    if (req.op !== 'repair_args') throw new Error(`Unknown op: ${req.op}`);
    const repaired = repairArgsPolicy(req.schema ?? undefined, req.raw);
    const result = repaired ? { repaired: true, ...repaired } : { repaired: false };
    return out.write(JSON.stringify(result));
  };
}

describe('Toolargs native policy', () => {
  test('matches TS reference across schema normalization, synonyms and type checks', () => {
    expect(verifyToolargsPolicy(referenceBridge())).toBe(9);
  });

  test('rejects invalid native replies', () => {
    expect(() =>
      repairArgsPolicy(undefined, '{}', (_, out) =>
        out.write(JSON.stringify({ repaired: true, args: 42, renamed: [] })),
      ),
    ).toThrow('Invalid native toolargs policy result.');
  });
});
