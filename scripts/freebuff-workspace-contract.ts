import { strict as assert } from 'node:assert';
import {
  extractWorkspaceOpenAiPromptPolicy,
  hasSecureSessionCookiePolicy,
  validateWorkspaceConfigPolicy,
  validateWorkspacePromptPolicy,
  workspaceEventToOpenAiChunkPolicy,
  workspaceUsageToOpenAiPolicy,
} from '../backend/providers/freebuff/workspace-policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

const UUID = '11111111-2222-3333-4444-555555555555';

export function verifyFreebuffWorkspace(bridge: ProviderBridge) {
  let count = 0;
  for (const cookie of [
    '',
    '__Secure-next-auth.session-token=',
    'other=1; __Secure-next-auth.session-token=tok123',
    '__Secure-next-auth.session-token=abc; theme=dark',
  ]) {
    assert.equal(hasSecureSessionCookiePolicy(cookie, bridge), hasSecureSessionCookiePolicy(cookie));
    count++;
  }

  for (const cfg of [
    { enabled: false, workspaceId: '', deviceSessionId: '', bindingId: '', instanceId: '', projectId: '', model: '', effort: '' },
    { enabled: true, workspaceId: UUID, deviceSessionId: UUID, bindingId: UUID, instanceId: UUID, projectId: 'proj_1', model: 'gpt-5', effort: 'high' },
    { enabled: true, workspaceId: 'nope', deviceSessionId: UUID, bindingId: UUID, instanceId: UUID, projectId: 'proj_1', model: 'gpt-5', effort: 'high' },
    { enabled: true, workspaceId: UUID, deviceSessionId: UUID, bindingId: UUID, instanceId: UUID, projectId: 'bad space', model: 'gpt-5', effort: 'high' },
    { enabled: true, workspaceId: UUID, deviceSessionId: UUID, bindingId: UUID, instanceId: UUID, projectId: 'proj_1', model: 'gpt-5', effort: 'max' },
  ]) {
    assert.deepEqual(validateWorkspaceConfigPolicy(cfg, bridge), validateWorkspaceConfigPolicy(cfg));
    count++;
  }

  for (const prompt of ['', '   ', 'hello', 42, 'x'.repeat(65_537)]) {
    assert.deepEqual(validateWorkspacePromptPolicy(prompt, bridge), validateWorkspacePromptPolicy(prompt));
    count++;
  }

  for (const [body, implicit] of [
    [null, false],
    [{ workspace_id: UUID, model: 'gpt-5', stream: true, messages: [{ role: 'user', content: 'hi' }] }, false],
    [{ model: 'freebuff/gpt-5', messages: [{ role: 'user', content: 'hi' }] }, true],
    [{ messages: [{ role: 'user', content: 'hi' }], temperature: 0.2 }, true],
    [{ workspace_id: UUID, model: 'other', messages: [{ role: 'user', content: 'hi' }] }, false],
    [{ workspace_id: UUID, stream: 'yes', messages: [{ role: 'user', content: 'hi' }] }, false],
    [{ workspace_id: UUID, messages: [{ role: 'system', content: 's' }] }, false],
    [{ workspace_id: UUID, messages: [{ role: 'user', content: 'hi', name: 'x' }] }, false],
  ] as const) {
    assert.deepEqual(
      extractWorkspaceOpenAiPromptPolicy(body, UUID, 'gpt-5', implicit, bridge),
      extractWorkspaceOpenAiPromptPolicy(body, UUID, 'gpt-5', implicit),
    );
    count++;
  }

  for (const usage of [{}, { inputTokens: 3, outputTokens: '4', totalTokens: 7 }, { inputTokens: 'bad', outputTokens: true }]) {
    assert.deepEqual(workspaceUsageToOpenAiPolicy(usage, bridge), workspaceUsageToOpenAiPolicy(usage));
    count++;
  }

  for (const ev of [
    { type: 'accepted', run_id: 'r1' },
    { type: 'text', id: '1', text: 'hello' },
    { type: 'reasoning', id: '2', text: 'think' },
    { type: 'completed', usage: { inputTokens: 1, outputTokens: 2, totalTokens: 3 } },
    { type: 'usage', usage: {} },
  ]) {
    assert.deepEqual(
      workspaceEventToOpenAiChunkPolicy(ev, 'r1', 'gpt-5', 100, bridge),
      workspaceEventToOpenAiChunkPolicy(ev, 'r1', 'gpt-5', 100),
    );
    count++;
  }

  return count;
}
