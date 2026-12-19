import { describe, expect, test } from 'bun:test';
import { verifyPlanPolicy } from '../scripts/plan-policy-contract';
import {
  autoOrderIndicesPolicy,
  keyProblemPolicy,
  lacksPolicy,
  refusesImagesPolicy,
} from '../backend/plan-policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

function referenceBridge(): ProviderBridge {
  return (input, out) => {
    const req = JSON.parse(input.toString());
    let result: any;
    switch (req.op) {
      case 'refuses_images':
        result = { refused: refusesImagesPolicy(req.status, req.message) };
        break;
      case 'lacks':
        result = { code: lacksPolicy(req) };
        break;
      case 'key_problem':
        result = { code: keyProblemPolicy(req) };
        break;
      case 'auto_order':
        result = { indices: autoOrderIndicesPolicy(req.requested, req.candidates) };
        break;
      default:
        throw new Error(`Unknown op: ${req.op}`);
    }
    return out.write(JSON.stringify(result));
  };
}

describe('Plan native policy', () => {
  test('matches TS reference across image refusal, capability, key, and auto-order matrices', () => {
    expect(verifyPlanPolicy(referenceBridge())).toBe(59);
  });

  test('rejects invalid native replies', () => {
    expect(() =>
      autoOrderIndicesPolicy('auto:fast', [{ reasoning: false, score: 1, latency: 1 }], (_, out) =>
        out.write(JSON.stringify({ indices: [5] })),
      ),
    ).toThrow('Invalid native plan policy result.');
  });
});
