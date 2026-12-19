import { describe, expect, test } from 'bun:test';
import { verifyAdminPolicy } from '../scripts/admin-policy-contract';
import {
  boundedAdminPolicy,
  checkProviderPrefixPolicy,
  sameServerAdminPolicy,
  validateAdminUrlPolicy,
  validateChosenRoutesPolicy,
} from '../backend/admin-policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

function referenceBridge(): ProviderBridge {
  return (input, out) => {
    const req = JSON.parse(input.toString());
    let result: any;
    switch (req.op) {
      case 'bounded':
        result = boundedAdminPolicy(req.value, req.lo, req.hi);
        break;
      case 'same_server':
        result = { same: sameServerAdminPolicy(req.a, req.b) };
        break;
      case 'validate_url':
        result = validateAdminUrlPolicy(req.raw, req.schemes);
        break;
      case 'check_prefix': {
        const r = checkProviderPrefixPolicy(req.typed, req.name, req.existing_ids);
        result = r.ok ? { ok: true, prefix: r.prefix, needs_suffix: r.needsSuffix } : r;
        break;
      }
      case 'validate_chosen_routes':
        result = validateChosenRoutesPolicy({
          kind: req.kind,
          ids: req.ids,
          spread: req.spread,
          backups: req.backups,
          paused: req.paused,
          zaiSteadyOnly: req.zai_steady_only,
          knownRoutes: req.known_routes,
        });
        break;
      default:
        throw new Error(`Unknown op: ${req.op}`);
    }
    const encoded = Buffer.from(JSON.stringify(result), 'utf8');
    if (encoded.length > out.length) return -encoded.length;
    return encoded.copy(out);
  };
}

describe('Admin native policy', () => {
  test('matches TS reference across bounds, origins, URLs, prefixes and route lists', () => {
    expect(verifyAdminPolicy(referenceBridge())).toBe(26);
  });

  test('rejects invalid native replies', () => {
    expect(() =>
      sameServerAdminPolicy('a', 'b', (_, out) => out.write(JSON.stringify({ same: 'yes' }))),
    ).toThrow('Invalid native admin policy result.');
  });
});
