import { strict as assert } from 'node:assert';
import {
  browserArgsPolicy,
  isSocksProxyPolicy,
  proxyHostPolicy,
  publicIpLiteralPolicy,
} from '../backend/browser-identity-policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

export function verifyBrowserPolicy(bridge: ProviderBridge) {
  let count = 0;
  for (const host of [
    '1.1.1.1',
    '8.8.8.8',
    '0.0.0.1',
    '10.0.0.1',
    '100.64.0.1',
    '127.0.0.1',
    '169.254.1.1',
    '172.16.0.1',
    '192.168.1.1',
    '192.0.2.1',
    '198.18.0.1',
    '203.0.113.1',
    '224.0.0.1',
    '::',
    '::1',
    'fc00::1',
    'fd00::1',
    'fe80::1',
    '2001:db8::1',
    '::ffff:192.168.1.1',
    '::ffff:1.1.1.1',
    '[2606:4700:4700::1111]',
    'not-an-ip',
  ]) {
    assert.equal(publicIpLiteralPolicy(host, bridge), publicIpLiteralPolicy(host));
    count++;
  }
  for (const url of [
    'socks5://127.0.0.1:1080',
    'socks5h://proxy:1080',
    'socks4://proxy:1080',
    'socks4a://proxy:1080',
    'socks://proxy:1080',
    'http://proxy.example:8080',
    'https://proxy.example:443',
    'bad',
    null,
  ]) {
    assert.equal(isSocksProxyPolicy(url, bridge), isSocksProxyPolicy(url));
    assert.equal(proxyHostPolicy(url, bridge), proxyHostPolicy(url));
    count += 2;
  }
  for (const headless of [true, false]) {
    assert.deepEqual(browserArgsPolicy(headless, bridge), browserArgsPolicy(headless));
    count++;
  }
  return count;
}
