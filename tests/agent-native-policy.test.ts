import { describe, expect, test } from 'bun:test';
import { verifyAgentPolicy } from '../scripts/agent-policy-contract';
import {
  chainSummaryPolicy,
  isProjectSourcePolicy,
  trustBehaviorPolicy,
  validateAgentFilesPolicy,
  validatePendingTurnsPolicy,
  validateProjectPreferencesPolicy,
} from '../backend/agent-policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

function referenceBridge(): ProviderBridge {
  return (input, out) => {
    const req = JSON.parse(input.toString());
    let result: any;
    switch (req.op) {
      case 'validate_project_preferences':
        result = validateProjectPreferencesPolicy({
          revision: req.revision,
          currentRevision: req.current_revision,
          instructions: req.instructions,
          templates: req.templates,
        });
        break;
      case 'is_project_source':
        result = { match: isProjectSourcePolicy(req.path, req.bytes) };
        break;
      case 'trust_behavior':
        result = trustBehaviorPolicy(req.path);
        break;
      case 'chain_summary':
        result = chainSummaryPolicy({
          name: req.name,
          description: req.description,
          stepNames: req.step_names,
          members: req.members,
        });
        break;
      case 'validate_attachments':
        result = validateAgentFilesPolicy(req.present ? req.files : undefined);
        break;
      case 'validate_pending_turns':
        result = validatePendingTurnsPolicy(req.value);
        break;
      default:
        throw new Error(`Unknown op: ${req.op}`);
    }
    return out.write(JSON.stringify(result));
  };
}

describe('Agent native policy', () => {
  test('matches TS reference across project preferences, trust rules and chain summaries', () => {
    expect(verifyAgentPolicy(referenceBridge())).toBe(39);
  });

  test('rejects invalid native replies', () => {
    expect(() =>
      trustBehaviorPolicy('AGENTS.md', (_, out) =>
        out.write(JSON.stringify({ instructions: true, behavior: 'bad' })),
      ),
    ).toThrow('Invalid native agent policy result.');
    expect(() =>
      validateProjectPreferencesPolicy(
        { revision: 'a', currentRevision: 'a', instructions: '', templates: [] },
        (_, out) => out.write(JSON.stringify({ ok: true, templates: 'bad' })),
      ),
    ).toThrow('Invalid native agent policy result.');
  });
});
