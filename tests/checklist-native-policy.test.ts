import { describe, expect, test } from 'bun:test';
import { verifyChecklistPolicy } from '../scripts/checklist-policy-contract';
import {
  agentRecoveryItemsPolicy,
  evaluateChecklistPolicy,
} from '../backend/checklist-policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

function referenceBridge(): ProviderBridge {
  return (input, out) => {
    const req = JSON.parse(input.toString());
    let result: any;
    switch (req.op) {
      case 'agent_recovery':
        result = { items: agentRecoveryItemsPolicy(req.input) };
        break;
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
  test('matches TS reference across readiness checks, agent recovery and sorting', () => {
    expect(verifyChecklistPolicy(referenceBridge())).toBe(7);
  });

  test('rejects invalid native replies', () => {
    expect(() =>
      agentRecoveryItemsPolicy(
        {
          desktop: true,
          engine_state: 'failed',
          engine_installed: true,
          engine_message: '',
          agent_key_problem: '',
          paused_sessions: [],
        },
        (_, out) =>
          out.write(
            JSON.stringify({
              items: [{ id: 'x', severity: 'critical', title: 't', detail: 'd', page: 'Agent' }],
            }),
          ),
      ),
    ).toThrow('Invalid native checklist policy result.');
  });
});
