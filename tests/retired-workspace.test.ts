import { expect, test } from 'bun:test';
import { retireWorkspace } from '../backend/storage/retired';
import type { Settings } from '../backend/types';

test('legacy imports retire only marked keys and keep restricted MCP servers restricted', () => {
  const client = { id: 'keep', name: 'Polygate Agent' };
  const servers = [{ id: 'files', keys: ['old'] }];
  const config = {
    keys: [{ id: 'old', agent: true }, client], defaultKeyId: 'old',
    agent: { sessions: [{}] }, agentBackups: true, agentMaxSteps: 30, agentFreeAllowDrift: true,
    mcp: { servers, agentTools: [{}] }, freebuff: { workspace: { enabled: true } },
  } as unknown as Settings;
  const expected = { keys: [client], mcp: { servers }, freebuff: { workspace: { enabled: true } } };
  expect<unknown>(retireWorkspace(config)).toEqual(expected);
  expect<unknown>(retireWorkspace(config)).toEqual(expected);
});
