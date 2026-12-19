import { strict as assert } from 'node:assert';
import {
  scopeOfKindPolicy,
  scopeOfUrlPolicy,
  splitVirtualExitPolicy,
} from '../backend/exit-group-policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

export function verifyExitPolicy(bridge: ProviderBridge) {
  let count = 0;
  for (const url of [
    'https://opencode.ai/v1/chat',
    'https://api.opencode.ai/v1/chat',
    'https://kilo.ai/api/gateway',
    'https://api.kilo.ai/api/gateway',
    'https://zcode.z.ai/api/v1',
    'https://sub.z.ai/api',
    'https://notopencode.ai/x',
    'https://example.com/v1',
    'not-a-url',
    '',
  ]) {
    assert.equal(scopeOfUrlPolicy(url, bridge), scopeOfUrlPolicy(url));
    count++;
  }
  for (const kind of ['free', 'kilo', 'zai', 'openai', '', undefined]) {
    assert.equal(scopeOfKindPolicy(kind, bridge), scopeOfKindPolicy(kind));
    count++;
  }
  for (const id of ['psiphon:us', 'surfshark:de:1', 'direct', ':bad', '']) {
    assert.deepEqual(splitVirtualExitPolicy(id, bridge), splitVirtualExitPolicy(id));
    count++;
  }
  return count;
}
