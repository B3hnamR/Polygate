import { describe, expect, test } from 'bun:test';
import { verifyZaiImportPolicy } from '../scripts/zai-import-policy-contract';
import {
  looksLikeSnapshotPolicy,
  parseSnapshotFieldsPolicy,
  splitSnapshotBlocksPolicy,
} from '../backend/providers/zai/import-policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

function referenceBridge(): ProviderBridge {
  return (input, out) => {
    const req = JSON.parse(input.toString());
    let result: any;
    switch (req.op) {
      case 'looks_like_snapshot':
        result = { matched: looksLikeSnapshotPolicy(req.text) };
        break;
      case 'split_snapshot_blocks':
        result = { blocks: splitSnapshotBlocksPolicy(req.text) };
        break;
      case 'parse_snapshot_fields':
        result = parseSnapshotFieldsPolicy(req.text);
        break;
      default:
        throw new Error(`Unknown op: ${req.op}`);
    }
    return out.write(JSON.stringify(result));
  };
}

describe('Z.ai native import policy', () => {
  test('matches TS reference across snapshot detection, splitting and field extraction', () => {
    expect(verifyZaiImportPolicy(referenceBridge())).toBe(21);
  });

  test('rejects invalid native replies', () => {
    expect(() =>
      looksLikeSnapshotPolicy('x', (_, out) => out.write(JSON.stringify({ matched: 'yes' }))),
    ).toThrow('Invalid native Z.ai import policy result.');
  });
});
