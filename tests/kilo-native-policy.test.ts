import { describe, expect, test } from 'bun:test';
import { verifyKiloPolicy } from '../scripts/kilo-policy-contract';
import {
  filterKiloCatalogPolicy,
  isKiloAddressLimitPolicy,
  kiloClampKeysPolicy,
  normalizeKiloStatusPolicy,
} from '../backend/providers/kilo/policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

function referenceBridge(): ProviderBridge {
  return (input, out) => {
    const req = JSON.parse(input.toString());
    for (const k of ['apiKey', 'token', 'authorization']) expect(req).not.toHaveProperty(k);
    let result: any;
    switch (req.op) {
      case 'filter_catalog':
        result = { models: filterKiloCatalogPolicy(req.rows) };
        break;
      case 'is_address_limit':
        result = { limited: isKiloAddressLimitPolicy(req.status, req.message) };
        break;
      case 'normalize_status':
        result = { status: normalizeKiloStatusPolicy(req.status, req.text) };
        break;
      case 'clamp_keys':
        result = kiloClampKeysPolicy(req);
        break;
      default:
        throw new Error(`Unknown op: ${req.op}`);
    }
    return out.write(JSON.stringify(result));
  };
}

describe('Kilo native policy', () => {
  test('matches TS reference across catalog, address-limit, paid-401, and clamp cases', () => {
    expect(verifyKiloPolicy(referenceBridge())).toBe(40);
  });

  test('rejects invalid native replies', () => {
    expect(() =>
      kiloClampKeysPolicy(
        { status: 400, maxTokens: 8192, maxCompletionTokens: null, maxOutputTokens: null },
        (_, out) => out.write(JSON.stringify({ keys: ['max_tokens'], limit: 123 })),
      ),
    ).toThrow('Invalid native Kilo policy result.');
  });
});
