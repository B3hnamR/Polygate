import { describe, expect, test } from 'bun:test';
import { verifyBrowserPolicy } from '../scripts/browser-policy-contract';
import {
  browserArgsPolicy,
  isSocksProxyPolicy,
  proxyHostPolicy,
  publicIpLiteralPolicy,
} from '../backend/browser-identity-policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

function referenceBridge(): ProviderBridge {
  return (input, out) => {
    const req = JSON.parse(input.toString());
    let result: any;
    switch (req.op) {
      case 'public_ip_literal':
        result = { public: publicIpLiteralPolicy(req.host) };
        break;
      case 'is_socks_proxy':
        result = { socks: isSocksProxyPolicy(req.proxy_url) };
        break;
      case 'proxy_host':
        result = { host: proxyHostPolicy(req.proxy_url) };
        break;
      case 'browser_args':
        result = { args: browserArgsPolicy(req.headless) };
        break;
      default:
        throw new Error(`Unknown op: ${req.op}`);
    }
    return out.write(JSON.stringify(result));
  };
}

describe('Browser identity native policy', () => {
  test('matches TS reference across IP filtering, proxy parsing and launch args', () => {
    expect(verifyBrowserPolicy(referenceBridge())).toBe(43);
  });

  test('rejects invalid native replies', () => {
    expect(() =>
      publicIpLiteralPolicy('1.1.1.1', (_, out) =>
        out.write(JSON.stringify({ public: 'yes' })),
      ),
    ).toThrow('Invalid native browser policy result.');
  });
});
