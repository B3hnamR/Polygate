import { strict as assert } from 'node:assert';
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

export function verifyZaiMailPolicy(bridge: ProviderBridge) {
  let count = 0;

  for (const raw of ['', '  @@Example.COM  ', 'sub.mail.org']) {
    assert.equal(normalizeDomainPolicy(raw, bridge), normalizeDomainPolicy(raw));
    count++;
  }

  for (const domain of ['mail.example.com', 'a.b', 'xn--bcher-kva.example', 'bad_domain.com', '']) {
    assert.equal(validDomainPolicy(domain, bridge), validDomainPolicy(domain));
    count++;
  }

  for (const raw of [
    '',
    'https://my-mail.acct.workers.dev/',
    'https://my-mail.acct.workers.dev/inbox/',
    'https://mail.example.com/inbox',
    'https://mail.example.com/inbox?foo=1',
    'https://user@mail.example.com/inbox',
    'https://mail.example.com/other',
    'ftp://mail.example.com/inbox',
    'not-a-url',
  ]) {
    assert.deepEqual(normalizeInboxUrlPolicy(raw, bridge), normalizeInboxUrlPolicy(raw));
    assert.equal(isCustomInboxUrlPolicy(raw, bridge), isCustomInboxUrlPolicy(raw));
    count += 2;
  }

  const expected = ruleSemanticsPolicy({
    enabled: true,
    actions: [{ type: 'worker', value: ['zai-mail'] }],
    matchers: [{ type: 'all', field: '', value: '' }],
  });
  for (const rule of [
    null,
    {},
    { enabled: true, actions: [{ type: 'worker', value: ['zai-mail'] }], matchers: [{ type: 'all' }] },
    { enabled: false, actions: [{ type: 'drop', value: [] }], matchers: [] },
    { enabled: true, actions: [{ type: 'forward', value: ['x@y.com'] }], matchers: [] },
  ]) {
    assert.deepEqual(ruleSemanticsPolicy(rule, bridge), ruleSemanticsPolicy(rule));
    assert.equal(
      isDisposableRulePolicy(rule, expected, bridge),
      isDisposableRulePolicy(rule, expected),
    );
    assert.equal(
      ruleFingerprintPolicy('zone1', 'example.com', 'zai-mail', rule, bridge),
      ruleFingerprintPolicy('zone1', 'example.com', 'zai-mail', rule),
    );
    count += 3;
  }

  return count;
}
