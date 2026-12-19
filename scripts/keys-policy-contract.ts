import { strict as assert } from 'node:assert';
import {
  deriveGrantKindsPolicy,
  grantKindPolicy,
  modelAllowedPolicy,
  validateWholePolicy,
} from '../backend/keys-policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

export function verifyKeysPolicy(bridge: ProviderBridge) {
  let count = 0;
  for (const input of [
    { hasExplicit: true, explicitKind: 'upstream', grant: 'p/m1' },
    { hasExplicit: true, explicitKind: 'qualified', grant: 'm1' },
    { hasExplicit: false, grant: 'p/m1' },
    { hasExplicit: false, grant: 'm1' },
  ]) {
    assert.equal(grantKindPolicy(input, bridge), grantKindPolicy(input));
    count++;
  }
  for (const input of [
    { model: 'p/m1', grants: [], upstreamId: 'm1' },
    { model: 'auto', grants: [{ grant: 'other', kind: 'qualified' as const }], upstreamId: undefined },
    { model: 'auto:fast', grants: [{ grant: 'other', kind: 'qualified' as const }], upstreamId: undefined },
    { model: 'p/m1', grants: [{ grant: 'p/m1', kind: 'qualified' as const }], upstreamId: 'm1' },
    { model: 'p/m1', grants: [{ grant: 'm1', kind: 'upstream' as const }], upstreamId: 'm1' },
    { model: 'p/m1', grants: [{ grant: 'm2', kind: 'upstream' as const }], upstreamId: 'm1' },
  ]) {
    assert.equal(modelAllowedPolicy(input, bridge), modelAllowedPolicy(input));
    count++;
  }
  for (const input of [
    { raw: undefined, lo: 1, hi: 64, label: 'Concurrent limit' },
    { raw: 0, lo: 1, hi: 64, label: 'Concurrent limit' },
    { raw: '', lo: 1, hi: 64, label: 'Concurrent limit' },
    { raw: 4.9, lo: 1, hi: 64, label: 'Concurrent limit' },
    { raw: 65, lo: 1, hi: 64, label: 'Concurrent limit' },
    { raw: 'abc', lo: 1, hi: 64, label: 'Concurrent limit' },
  ]) {
    assert.deepEqual(validateWholePolicy(input, bridge), validateWholePolicy(input));
    count++;
  }
  for (const input of [
    {
      grants: ['saved/a', 'p/b', 'u1', 'legacy/x', 'legacy-u'],
      savedGrants: ['saved/a'],
      savedKinds: { 'saved/a': 'upstream' },
      modelIds: ['p/b'],
      upstreamIds: ['u1'],
    },
  ]) {
    assert.deepEqual(deriveGrantKindsPolicy(input, bridge), deriveGrantKindsPolicy(input));
    count++;
  }
  return count;
}
