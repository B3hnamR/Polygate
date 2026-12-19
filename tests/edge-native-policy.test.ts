import { describe, expect, test } from 'bun:test';
import { verifyEdgePolicy } from '../scripts/edge-policy-contract';
import {
  exhaustionDecisionPolicy,
  toolTrimPolicy,
  validateChainPolicy,
} from '../backend/edge-policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

function referenceBridge(): ProviderBridge {
  return (input, out) => {
    const req = JSON.parse(input.toString());
    let result: any;
    switch (req.op) {
      case 'exhaustion':
        result = exhaustionDecisionPolicy(req);
        break;
      case 'tool_trim':
        result = toolTrimPolicy(req.toolNames, req.required);
        break;
      case 'validate_chain':
        result = validateChainPolicy(req);
        break;
      default:
        throw new Error(`Unknown op: ${req.op}`);
    }
    return out.write(JSON.stringify(result));
  };
}

describe('Gateway edge native policy', () => {
  test('matches TS reference across exhaustion, tooltrim, and chain validation', () => {
    expect(verifyEdgePolicy(referenceBridge())).toBe(51);
  });

  test('rejects invalid native replies', () => {
    expect(() =>
      toolTrimPolicy(['bash', 'custom'], [], (_, out) =>
        out.write(JSON.stringify({ trim: true, keepIndices: [9], dropped: [] })),
      ),
    ).toThrow('Invalid native edge policy result.');
    expect(() =>
      validateChainPolicy(
        { name: 'ok', collidesModel: false, collidesChain: false, steps: ['auto'], knownMask: [true], description: '', enabledValid: true },
        (_, out) => out.write(JSON.stringify({ ok: false, code: 'bogus', step: null, name: null, steps: [], description: null })),
      ),
    ).toThrow('Invalid native edge policy result.');
  });
});
