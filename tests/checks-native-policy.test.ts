import { describe, expect, test } from 'bun:test';
import { verifyChecksPolicy } from '../scripts/checks-policy-contract';
import {
  autoCheckMinutesPolicy,
  formatCheckRunNotePolicy,
  isSharedProviderPolicy,
  pickNextAutoCheckPolicy,
} from '../backend/model-checks-policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

function referenceBridge(): ProviderBridge {
  return (input, out) => {
    const req = JSON.parse(input.toString());
    let result: any;
    switch (req.op) {
      case 'is_shared':
        result = { shared: isSharedProviderPolicy(req.kind) };
        break;
      case 'auto_check_minutes':
        result = {
          minutes: autoCheckMinutesPolicy({
            ownMinutes: req.own_minutes ?? undefined,
            autoProbe: req.auto_probe,
            kind: req.kind,
            refreshMinutes: req.refresh_minutes,
          }),
        };
        break;
      case 'pick_next_auto_check':
        result = {
          id:
            pickNextAutoCheckPolicy({
              minutes: req.minutes,
              now: req.now,
              candidates: req.candidates,
            }) ?? null,
        };
        break;
      case 'format_run_note':
        result = {
          note:
            formatCheckRunNotePolicy({
              halted: req.halted,
              stopped: req.stopped,
              done: req.done,
              total: req.total,
              limited: req.limited,
            }) ?? null,
        };
        break;
      default:
        throw new Error(`Unknown op: ${req.op}`);
    }
    return out.write(JSON.stringify(result));
  };
}

describe('Model checks native policy', () => {
  test('matches TS reference across scheduling, sharing and run notes', () => {
    expect(verifyChecksPolicy(referenceBridge())).toBe(16);
  });

  test('rejects invalid native replies', () => {
    expect(() =>
      isSharedProviderPolicy('free', (_, out) => out.write(JSON.stringify({ shared: 'yes' }))),
    ).toThrow('Invalid native model checks policy result.');
  });
});
