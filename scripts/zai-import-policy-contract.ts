import { strict as assert } from 'node:assert';
import {
  looksLikeSnapshotPolicy,
  parseSnapshotFieldsPolicy,
  splitSnapshotBlocksPolicy,
} from '../backend/providers/zai/import-policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

export function verifyZaiImportPolicy(bridge: ProviderBridge) {
  let count = 0;
  const samples = [
    '',
    'just-a-bare-jwt',
    '# ZCode account snapshot\nemail: a@example.test\naccess_token: tok1\n---\nemail: b@example.test\ntoken: tok2\n',
    'account_id: id1\naccess_token: tok1\naccount_id: id2\naccess_token: tok2\n',
    'captured_at: 1\naccess_token: tok1\ncaptured_at: 2\naccess_token: tok2\n',
    'email: missing@example.test\nname: no-token\n',
    'access_token: tok1\n' + 'x'.repeat(24580),
  ];
  for (const sample of samples) {
    assert.equal(looksLikeSnapshotPolicy(sample, bridge), looksLikeSnapshotPolicy(sample));
    assert.deepEqual(splitSnapshotBlocksPolicy(sample, bridge), splitSnapshotBlocksPolicy(sample));
    assert.deepEqual(parseSnapshotFieldsPolicy(sample, bridge), parseSnapshotFieldsPolicy(sample));
    count += 3;
  }
  return count;
}
