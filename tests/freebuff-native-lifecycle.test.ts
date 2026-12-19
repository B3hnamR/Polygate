import { describe, expect, test } from 'bun:test';
import { verifyFreebuffLifecycle } from '../scripts/freebuff-lifecycle-contract';
import {
  classifyRouteCheckStatus,
  classifySessionGatePolicy,
  decideAdmissionOutcome,
  decideAttemptFailure,
} from '../backend/providers/freebuff/lifecycle-policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

function referenceBridge(): ProviderBridge {
  return (input, out) => {
    const req = JSON.parse(input.toString());
    expect(req.op).toBe('lifecycle');
    const c = req.command;
    for (const key of ['token', 'instanceId', 'currentInstanceId', 'accountId', 'message', 'error']) {
      expect(c).not.toHaveProperty(key);
    }
    let result: any;
    switch (c.action) {
      case 'gate':
        result = { gate: classifySessionGatePolicy(c.statusCode ?? undefined, c.errorCode) };
        break;
      case 'admission':
        result = decideAdmissionOutcome({
          status: c.status,
          hasInstanceId: c.hasInstanceId,
          hasCurrentInstanceId: c.hasCurrentInstanceId,
          hadTakeover: c.hadTakeover,
        });
        break;
      case 'attempt_failure':
        result = decideAttemptFailure({
          statusCode: c.statusCode ?? undefined,
          errorCode: c.errorCode,
          hadActiveSession: c.hadActiveSession,
          hasMore: c.hasMore,
          aborted: c.aborted,
        });
        break;
      case 'route_check':
        result = { chat: classifyRouteCheckStatus(c.statusCode ?? undefined) };
        break;
      default:
        throw new Error(`Unknown action: ${c.action}`);
    }
    return out.write(JSON.stringify(result));
  };
}

describe('Freebuff native lifecycle policy', () => {
  test('matches TS reference across gate, admission, failure, and route check matrices', () => {
    expect(verifyFreebuffLifecycle(referenceBridge())).toBe(525);
  });

  test('rejects invalid native lifecycle responses', () => {
    expect(() =>
      classifySessionGatePolicy(410, 'session_expired', (_, out) =>
        out.write(JSON.stringify({ gate: 'bogus' })),
      ),
    ).toThrow('Invalid native Freebuff lifecycle policy result.');
    expect(() =>
      decideAdmissionOutcome(
        { status: 'active', hasInstanceId: true, hasCurrentInstanceId: false, hadTakeover: false },
        (_, out) => out.write(JSON.stringify({ outcome: 'unknown', httpStatus: null })),
      ),
    ).toThrow('Invalid native Freebuff lifecycle policy result.');
    expect(() =>
      decideAttemptFailure(
        { statusCode: 403, hadActiveSession: false, hasMore: true, aborted: false },
        (_, out) => out.write(JSON.stringify({ gate: null, releaseSession: 'yes', clearActive: false, cooldownSeconds: 120, retry: true })),
      ),
    ).toThrow('Invalid native Freebuff lifecycle policy result.');
    expect(() =>
      classifyRouteCheckStatus(401, (_, out) => out.write(JSON.stringify({ chat: 'ok' }))),
    ).toThrow('Invalid native Freebuff lifecycle policy result.');
  });
});
