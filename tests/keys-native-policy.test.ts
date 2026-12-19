import { describe, expect, test } from 'bun:test';
import { verifyKeysPolicy } from '../scripts/keys-policy-contract';
import {
  deriveGrantKindsPolicy,
  grantKindPolicy,
  modelAllowedPolicy,
  validateWholePolicy,
} from '../backend/keys-policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

function referenceBridge(): ProviderBridge {
  return (input, out) => {
    const req = JSON.parse(input.toString());
    let result: any;
    switch (req.op) {
      case 'grant_kind':
        result = {
          kind: grantKindPolicy({
            hasExplicit: req.has_explicit,
            explicitKind: req.explicit_kind ?? undefined,
            grant: req.grant,
          }),
        };
        break;
      case 'model_allowed':
        result = {
          allowed: modelAllowedPolicy({
            model: req.model,
            grants: req.grants,
            upstreamId: req.upstream_id ?? undefined,
          }),
        };
        break;
      case 'validate_whole': {
        const res = validateWholePolicy({
          raw: req.blank ? undefined : req.num === null ? NaN : req.num,
          lo: req.lo,
          hi: req.hi,
          label: req.label,
        });
        result = res.ok ? { ok: true, value: res.value ?? null } : res;
        break;
      }
      case 'derive_grant_kinds':
        result = {
          kinds: deriveGrantKindsPolicy({
            grants: req.grants,
            savedGrants: req.saved_grants,
            savedKinds: req.saved_kinds,
            modelIds: req.model_ids,
            upstreamIds: req.upstream_ids,
          }),
        };
        break;
      default:
        throw new Error(`Unknown op: ${req.op}`);
    }
    return out.write(JSON.stringify(result));
  };
}

describe('Keys native policy', () => {
  test('matches TS reference across grant kinds, allow-lists and numeric limits', () => {
    expect(verifyKeysPolicy(referenceBridge())).toBe(17);
  });

  test('rejects invalid native replies', () => {
    expect(() =>
      grantKindPolicy({ hasExplicit: false, grant: 'p/m' }, (_, out) =>
        out.write(JSON.stringify({ kind: 'bogus' })),
      ),
    ).toThrow('Invalid native keys policy result.');
    expect(() =>
      modelAllowedPolicy({ model: 'p/m', grants: [] }, (_, out) =>
        out.write(JSON.stringify({ allowed: 'yes' })),
      ),
    ).toThrow('Invalid native keys policy result.');
  });
});
