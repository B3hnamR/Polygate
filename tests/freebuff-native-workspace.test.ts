import { describe, expect, test } from 'bun:test';
import { verifyFreebuffWorkspace } from '../scripts/freebuff-workspace-contract';
import {
  extractWorkspaceOpenAiPromptPolicy,
  hasSecureSessionCookiePolicy,
  validateWorkspaceConfigPolicy,
  validateWorkspacePromptPolicy,
  workspaceEventToOpenAiChunkPolicy,
  workspaceUsageToOpenAiPolicy,
} from '../backend/providers/freebuff/workspace-policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

function referenceBridge(): ProviderBridge {
  return (input, out) => {
    const req = JSON.parse(input.toString());
    if (req.op !== 'workspace') throw new Error(`Unknown op: ${req.op}`);
    const cmd = req.command;
    let result: any;
    switch (cmd.op) {
      case 'has_session_cookie':
        result = { ok: hasSecureSessionCookiePolicy(cmd.cookie) };
        break;
      case 'validate_config':
        result = validateWorkspaceConfigPolicy({
          enabled: cmd.enabled,
          workspaceId: cmd.workspace_id,
          deviceSessionId: cmd.device_session_id,
          bindingId: cmd.binding_id,
          instanceId: cmd.instance_id,
          projectId: cmd.project_id,
          model: cmd.model,
          effort: cmd.effort,
        });
        break;
      case 'validate_prompt':
        result = validateWorkspacePromptPolicy(cmd.prompt);
        break;
      case 'extract_openai_prompt':
        result = extractWorkspaceOpenAiPromptPolicy(
          cmd.body,
          cmd.workspace_id,
          cmd.model,
          cmd.allow_implicit_workspace_id,
        );
        break;
      case 'usage_to_openai':
        result = workspaceUsageToOpenAiPolicy(cmd.usage);
        break;
      case 'event_to_openai_chunk':
        result = workspaceEventToOpenAiChunkPolicy(cmd.event, cmd.run_id, cmd.model, cmd.created);
        break;
      default:
        throw new Error(`Unknown workspace op: ${cmd.op}`);
    }
    const encoded = Buffer.from(JSON.stringify(result), 'utf8');
    if (encoded.length > out.length) return -encoded.length;
    return encoded.copy(out);
  };
}

describe('Freebuff native workspace policy', () => {
  test('matches TS reference across cookies, config, prompts, usage and event chunks', () => {
    expect(verifyFreebuffWorkspace(referenceBridge())).toBe(30);
  });

  test('rejects invalid native replies', () => {
    expect(() =>
      hasSecureSessionCookiePolicy('a=b', (_, out) => out.write(JSON.stringify({ ok: 'yes' }))),
    ).toThrow('Invalid native Freebuff workspace policy result.');
  });
});
