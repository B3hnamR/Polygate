import { describe, expect, test } from 'bun:test';
import { verifyZaiMailPolicy } from '../scripts/zai-mail-policy-contract';
import {
  isCustomInboxUrlPolicy,
  isDisposableRulePolicy,
  normalizeDomainPolicy,
  normalizeInboxUrlPolicy,
  ruleFingerprintPolicy,
  ruleSemanticsPolicy,
  validDomainPolicy,
} from '../backend/providers/zai/mail-policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

function referenceBridge(): ProviderBridge {
  return (input, out) => {
    const req = JSON.parse(input.toString());
    let result: any;
    switch (req.op) {
      case 'normalize_domain':
        result = { domain: normalizeDomainPolicy(req.raw) };
        break;
      case 'valid_domain':
        result = { valid: validDomainPolicy(req.domain) };
        break;
      case 'normalize_inbox_url':
        result = normalizeInboxUrlPolicy(req.raw);
        break;
      case 'is_custom_inbox_url':
        result = { custom: isCustomInboxUrlPolicy(req.raw) };
        break;
      case 'rule_semantics':
        result = ruleSemanticsPolicy(req.rule);
        break;
      case 'is_disposable_rule':
        result = { disposable: isDisposableRulePolicy(req.rule, req.expected) };
        break;
      case 'rule_fingerprint':
        result = { fingerprint: ruleFingerprintPolicy(req.zone_id, req.domain, req.worker, req.rule) };
        break;
      default:
        throw new Error(`Unknown op: ${req.op}`);
    }
    const encoded = Buffer.from(JSON.stringify(result), 'utf8');
    if (encoded.length > out.length) return -encoded.length;
    return encoded.copy(out);
  };
}

describe('Z.ai native mail policy', () => {
  test('matches TS reference across domains, inbox URLs and rule checks', () => {
    expect(verifyZaiMailPolicy(referenceBridge())).toBe(41);
  });

  test('rejects invalid native replies', () => {
    expect(() =>
      validDomainPolicy('a.com', (_, out) => out.write(JSON.stringify({ valid: 'yes' }))),
    ).toThrow('Invalid native Z.ai mail policy result.');
  });
});
