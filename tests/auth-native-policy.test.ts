import { describe, expect, test } from 'bun:test';
import { verifyAuthPolicy } from '../scripts/auth-policy-contract';
import {
  clientIpPolicy,
  dashboardPathPolicy,
  hostAllowedPolicy,
  isHttpsPolicy,
  passwordChangePolicy,
} from '../backend/auth-policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

function referenceBridge(): ProviderBridge {
  return (input, out) => {
    const req = JSON.parse(input.toString());
    for (const k of ['password', 'current', 'next', 'token', 'cookie']) expect(req).not.toHaveProperty(k);
    let result: any;
    switch (req.op) {
      case 'dashboard_path':
        result = { path: dashboardPathPolicy(req.raw) };
        break;
      case 'host_allowed':
        result = { allowed: hostAllowedPolicy(req) };
        break;
      case 'client_ip':
        result = { ip: clientIpPolicy(req) };
        break;
      case 'is_https':
        result = { https: isHttpsPolicy(req) };
        break;
      case 'password_change':
        result = passwordChangePolicy(req);
        break;
      default:
        throw new Error(`Unknown op: ${req.op}`);
    }
    return out.write(JSON.stringify(result));
  };
}

describe('Dashboard auth native policy', () => {
  test('matches TS reference across paths, hosts, proxy IPs, HTTPS, and password rules', () => {
    expect(verifyAuthPolicy(referenceBridge())).toBe(103);
  });

  test('rejects invalid native replies', () => {
    expect(() =>
      passwordChangePolicy(
        { envManaged: false, retryAfter: 0, currentMatches: true, nextLen: 16 },
        (_, out) => out.write(JSON.stringify({ ok: false, error: 'bogus' })),
      ),
    ).toThrow('Invalid native dashboard auth policy result.');
  });
});
