import { agentPolicy } from './state';
import { validateAgentFilesPolicy } from './agent-policy';
import type { AgentFile } from './agent-attachments';

export function agentFiles(value: unknown): AgentFile[] {
  const check = validateAgentFilesPolicy(value, agentPolicy);
  if (!check.ok) throw new Error(check.error);
  const items = Array.isArray(value) ? value : [];
  return check.normalized.map((meta, i) => ({
    name: meta.name,
    mime: meta.mime,
    data: items[i].data,
    source: { type: 'inline' },
  }));
}
