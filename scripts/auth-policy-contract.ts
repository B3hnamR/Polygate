import { strict as assert } from 'node:assert';
import {
  clientIpPolicy,
  dashboardPathPolicy,
  hostAllowedPolicy,
  isHttpsPolicy,
  passwordChangePolicy,
} from '../backend/auth-policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

export function verifyAuthPolicy(bridge: ProviderBridge) {
  let count = 0;
  for (const raw of ['', '/', '/polygate', '/polygate/', '/a/b/c', '/a/../b', 'no-slash']) {
    assert.equal(dashboardPathPolicy(raw, bridge), dashboardPathPolicy(raw));
    count++;
  }
  for (const hostHeader of ['127.0.0.1:14317', 'localhost:80', '[::1]:14317', 'app.example.test:443', 'evil.test']) {
    for (const httpsActive of [false, true]) {
      const input = {
        hostHeader,
        allowAnyHost: false,
        allowedHosts: ['allowed.example.test'],
        httpsActive,
        httpsDomain: 'app.example.test',
        httpsIp: '203.0.113.10',
      };
      assert.equal(hostAllowedPolicy(input, bridge), hostAllowedPolicy(input));
      count++;
    }
  }
  for (const trustProxy of [false, true]) {
    for (const proxyHops of [0, 1, 2]) {
      for (const forwardedFor of ['', '1.1.1.1', 'evil, 2.2.2.2, 3.3.3.3']) {
        const input = { trustProxy, proxyHops, forwardedFor, remoteAddress: '10.0.0.1' };
        assert.equal(clientIpPolicy(input, bridge), clientIpPolicy(input));
        count++;
      }
    }
  }
  for (const socketEncrypted of [false, true]) {
    for (const cookieSecure of ['auto', '0', '1']) {
      for (const trustProxy of [false, true]) {
        for (const forwardedProto of ['', 'http', 'https, http']) {
          const input = { socketEncrypted, cookieSecure, trustProxy, forwardedProto };
          assert.equal(isHttpsPolicy(input, bridge), isHttpsPolicy(input));
          count++;
        }
      }
    }
  }
  for (const envManaged of [false, true]) {
    for (const retryAfter of [0, 60]) {
      for (const currentMatches of [false, true]) {
        for (const nextLen of [0, 11, 12, 24]) {
          const input = { envManaged, retryAfter, currentMatches, nextLen };
          assert.deepEqual(passwordChangePolicy(input, bridge), passwordChangePolicy(input));
          count++;
        }
      }
    }
  }
  return count;
}
