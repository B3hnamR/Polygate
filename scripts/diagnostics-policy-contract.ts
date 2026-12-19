import { strict as assert } from 'node:assert';
import {
  parseTracePolicy,
  requestHeaderKindPolicy,
  responseHeaderPlainPolicy,
} from '../backend/diagnostics-policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

export function verifyDiagnosticsPolicy(bridge: ProviderBridge) {
  let count = 0;
  for (const name of [
    'authorization',
    'Cookie',
    'x-api-key',
    'x-relay-key',
    'user-agent',
    'content-type',
    'x-session-id',
    'x-request-id',
    'accept-language',
  ]) {
    assert.equal(requestHeaderKindPolicy(name, bridge), requestHeaderKindPolicy(name));
    assert.equal(responseHeaderPlainPolicy(name, bridge), responseHeaderPlainPolicy(name));
    count += 2;
  }
  for (const name of ['retry-after', 'x-ratelimit-remaining', 'cf-ray', 'x-usage-tokens', 'set-cookie']) {
    assert.equal(responseHeaderPlainPolicy(name, bridge), responseHeaderPlainPolicy(name));
    count++;
  }
  for (const text of ['', 'ip=1.2.3.4\ncolo=FRA\nloc=DE\nwarp=on\nextra=drop\n', 'gateway=1\nhttp=http/2\ntls=TLSv1.3']) {
    assert.deepEqual(parseTracePolicy(text, bridge), parseTracePolicy(text));
    count++;
  }
  return count;
}
