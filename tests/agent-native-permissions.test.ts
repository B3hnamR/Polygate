import { describe, expect, test } from 'bun:test';
import { verifyAgentPermissions } from '../scripts/agent-permissions-contract';
import {
  decideAgentPermissionPolicy,
  validateProjectRulePolicy,
} from '../backend/agent-permissions-policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

function referenceBridge(): ProviderBridge {
  return (input, out) => {
    const req = JSON.parse(input.toString());
    if (req.op === 'validate_rule') {
      return out.write(
        JSON.stringify({ valid: validateProjectRulePolicy(req.action, req.resources, req.effect) }),
      );
    }
    if (req.op === 'decide') {
      return out.write(JSON.stringify({ decision: decideAgentPermissionPolicy(req) }));
    }
    throw new Error(`Unknown op: ${req.op}`);
  };
}

describe('Agent native permission policy', () => {
  test('matches TS reference across rule validation and permission decision matrices', () => {
    expect(verifyAgentPermissions(referenceBridge())).toBe(354);
  });

  test('rejects invalid native replies', () => {
    expect(() =>
      decideAgentPermissionPolicy(
        { mode: 'rules', action: 'shell', resources: ['ls'], rules: [], inspections: [] },
        (_, out) => out.write(JSON.stringify({ decision: 'maybe' })),
      ),
    ).toThrow('Invalid native Agent permission result.');
    expect(() =>
      validateProjectRulePolicy('shell', ['ls'], 'allow', (_, out) =>
        out.write(JSON.stringify({ valid: 'yes' })),
      ),
    ).toThrow('Invalid native Agent permission result.');
  });
});
