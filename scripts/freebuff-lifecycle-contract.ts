import { strict as assert } from 'node:assert';
import {
  classifyRouteCheckStatus,
  classifySessionGatePolicy,
  decideAdmissionOutcome,
  decideAttemptFailure,
} from '../backend/providers/freebuff/lifecycle-policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

export function verifyFreebuffLifecycle(bridge: ProviderBridge) {
  let count = 0;
  for (const statusCode of [undefined, 200, 400, 401, 403, 409, 410, 428, 429, 500, 503]) {
    for (const errorCode of [
      null,
      'session_expired',
      'waiting_room_required',
      'session_superseded',
      'free_mode_cli_required',
      'other',
    ]) {
      assert.equal(
        classifySessionGatePolicy(statusCode, errorCode, bridge),
        classifySessionGatePolicy(statusCode, errorCode),
      );
      count++;
    }
    assert.equal(
      classifyRouteCheckStatus(statusCode, bridge),
      classifyRouteCheckStatus(statusCode),
    );
    count++;
  }

  for (const status of [
    'active',
    'disabled',
    'country_blocked',
    'banned',
    'model_locked',
    'model_unavailable',
    'premium_slot_taken',
    'purchase_claim_released',
    'purchase_in_use',
    'purchase_capacity',
    'rate_limited',
    'spend_limited',
    'ip_capped',
    'queued',
    'none',
    'unknown',
  ]) {
    for (const hasInstanceId of [false, true]) {
      for (const hasCurrentInstanceId of [false, true]) {
        for (const hadTakeover of [false, true]) {
          const input = { status, hasInstanceId, hasCurrentInstanceId, hadTakeover };
          assert.deepEqual(decideAdmissionOutcome(input, bridge), decideAdmissionOutcome(input));
          count++;
        }
      }
    }
  }

  for (const statusCode of [undefined, 400, 401, 403, 409, 410, 428, 429, 500, 502]) {
    for (const errorCode of [null, 'free_mode_cli_required', 'session_superseded', 'session_expired']) {
      for (const hadActiveSession of [false, true]) {
        for (const hasMore of [false, true]) {
          for (const aborted of [false, true]) {
            const input = { statusCode, errorCode, hadActiveSession, hasMore, aborted };
            assert.deepEqual(decideAttemptFailure(input, bridge), decideAttemptFailure(input));
            count++;
          }
        }
      }
    }
  }

  return count;
}
