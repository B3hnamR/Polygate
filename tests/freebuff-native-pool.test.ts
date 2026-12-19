import { describe, expect, test } from 'bun:test';
import { verifyFreebuffPool } from '../scripts/freebuff-pool-contract';
import {
  breakerAllow,
  breakerCanAllow,
  breakerCooldown,
  breakerFailure,
  breakerReset,
  breakerSnapshot,
  breakerSuccess,
  breakerTrip,
  computePoolAvailability,
  pickPoolCandidateIndex,
  type BreakerCore,
} from '../backend/providers/freebuff/pool-policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

const FORBIDDEN = ['token', 'id', 'reason', 'lastReason', 'email', 'cookie'];

function referenceBridge(): ProviderBridge {
  return (input, out) => {
    const req = JSON.parse(input.toString());
    expect(req.op).toBe('pool');
    const c = req.command;
    for (const k of FORBIDDEN) expect(c).not.toHaveProperty(k);
    let result: any;
    switch (c.action) {
      case 'can_allow':
        result = { allowed: breakerCanAllow(c.breaker, c.now) };
        break;
      case 'allow':
        result = breakerAllow(c.breaker, c.now);
        break;
      case 'success':
        result = { breaker: breakerSuccess(c.breaker) };
        break;
      case 'failure':
        result = { breaker: breakerFailure(c.breaker, c.now) };
        break;
      case 'trip':
        result = { breaker: breakerTrip(c.breaker, c.now) };
        break;
      case 'cooldown':
        result = { breaker: breakerCooldown(c.breaker, c.seconds, c.now) };
        break;
      case 'reset':
        result = { breaker: breakerReset(c.breaker) };
        break;
      case 'snapshot':
        result = breakerSnapshot(c.breaker, c.now);
        break;
      case 'pick':
        result = { index: pickPoolCandidateIndex(c.candidates) };
        break;
      case 'availability':
        result = computePoolAvailability(c.accounts, c.workspaceEnabled, c.deviceWorkerRunning);
        break;
      default:
        throw new Error(`Unknown action: ${c.action}`);
    }
    return out.write(JSON.stringify(result));
  };
}

describe('Freebuff native pool policy', () => {
  test('matches TS reference across breaker, pick, and availability contracts', () => {
    expect(verifyFreebuffPool(referenceBridge())).toBe(37);
  });

  test('rejects invalid native breaker, pick, and availability replies', () => {
    const base: BreakerCore = {
      state: 'closed',
      consecutiveFailures: 0,
      halfOpenSuccesses: 0,
      openUntil: null,
      probing: false,
      trips: 0,
    };
    expect(() =>
      breakerAllow(base, 1000, (_, out) => out.write(JSON.stringify({ allowed: 'yes', breaker: base }))),
    ).toThrow('Invalid native Freebuff pool policy result.');
    expect(() =>
      breakerSuccess(base, (_, out) =>
        out.write(JSON.stringify({ breaker: { ...base, state: 'broken' } })),
      ),
    ).toThrow('Invalid native Freebuff pool policy result.');
    expect(() =>
      pickPoolCandidateIndex([{ eligible: false, allowed: true, score: 0, lastUsed: 0 }], (_, out) =>
        out.write(JSON.stringify({ index: 0 })),
      ),
    ).toThrow('Invalid native Freebuff pool policy result.');
    expect(() =>
      computePoolAvailability([], false, false, (_, out) => out.write(JSON.stringify({ total: 1 }))),
    ).toThrow('Invalid native Freebuff pool policy result.');
  });
});
