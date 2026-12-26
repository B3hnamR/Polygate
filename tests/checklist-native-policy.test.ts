import { describe, expect, test } from 'bun:test';
import { verifyChecklistPolicy } from '../scripts/checklist-policy-contract';
import {
  evaluateChecklistPolicy,
} from '../backend/checklist-policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

function referenceBridge(): ProviderBridge {
  return (input, out) => {
    const req = JSON.parse(input.toString());
    let result: any;
    switch (req.op) {
      case 'evaluate': {
        const { op: _op, ...rest } = req;
        result = { items: evaluateChecklistPolicy(rest) };
        break;
      }
      default:
        throw new Error(`Unknown op: ${req.op}`);
    }
    return out.write(JSON.stringify(result));
  };
}

describe('Checklist native policy', () => {
  test('matches TS reference across readiness checks and sorting', () => {
    expect(verifyChecklistPolicy(referenceBridge())).toBe(4);
  });

  test('rejects invalid native replies', () => {
    expect(() =>
      evaluateChecklistPolicy(
        {} as Parameters<typeof evaluateChecklistPolicy>[0],
        (_, out) =>
          out.write(
            JSON.stringify({
              items: [{ id: 'x', severity: 'critical', title: 't', detail: 'd', page: 'Models' }],
            }),
          ),
      ),
    ).toThrow('Invalid native checklist policy result.');
  });
});
