import { strict as assert } from 'node:assert';
import {
  classifyCleanRoutePolicy,
  isNonProxyErrorPolicy,
  isValidStoredProxyPolicy,
  parseHttpHeadPolicy,
  sortCleanProxyIndicesPolicy,
} from '../backend/providers/deepai/proxy-policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

export function verifyDeepaiProxyPolicy(bridge: ProviderBridge) {
  let count = 0;
  for (const raw of [
    null,
    { url: 'http://1.2.3.4:80', proxy: 'http://1.2.3.4:80', proto: 'http', host: '1.2.3.4', port: 80, latencyMs: 12 },
    { url: 'http://1.2.3.4:80', proxy: 'http://1.2.3.4:80', proto: 'ftp', host: '1.2.3.4', port: 80, latencyMs: 12 },
    { url: 'http://1.2.3.4:80', proxy: 'http://1.2.3.4:80', proto: 'socks5', host: '1.2.3.4', port: 0, latencyMs: 12 },
  ]) {
    assert.equal(isValidStoredProxyPolicy(raw, bridge), isValidStoredProxyPolicy(raw));
    count++;
  }
  const rows = [
    { index: 0, chat_ok: false, chat_latency_ms: null, latency_ms: 50 },
    { index: 1, chat_ok: true, chat_latency_ms: 200, latency_ms: 100 },
    { index: 2, chat_ok: true, chat_latency_ms: 100, latency_ms: 300 },
  ];
  assert.deepEqual(sortCleanProxyIndicesPolicy(rows, bridge), sortCleanProxyIndicesPolicy(rows));
  count++;

  for (const [status, html] of [
    [400, false],
    [404, false],
    [429, false],
    [429, true],
    [403, true],
    [200, false],
  ] as const) {
    assert.equal(isNonProxyErrorPolicy(status, html, bridge), isNonProxyErrorPolicy(status, html));
    count++;
  }
  for (const [status, body, html] of [
    [429, '{"error":"rate"}', false],
    [403, '<html>waf</html>', true],
    [502, 'bad gateway', false],
    [200, '', false],
    [200, 'not-json', false],
    [200, '[]', false],
    [200, '{"code":"check_in_refused"}', false],
    [200, '{"ok":true}', false],
    [200, '{"enabled":false}', false],
    [200, '{"check_in":{}}', false],
    [200, '{"foo":1}', false],
  ] as const) {
    assert.deepEqual(
      classifyCleanRoutePolicy(status, body, html, bridge),
      classifyCleanRoutePolicy(status, body, html),
    );
    count++;
  }
  for (const head of [
    'HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked',
    'HTTP/1.0 403 Forbidden\r\ncontent-type: text/html',
    'MALFORMED',
  ]) {
    assert.deepEqual(parseHttpHeadPolicy(head, bridge), parseHttpHeadPolicy(head));
    count++;
  }
  return count;
}
