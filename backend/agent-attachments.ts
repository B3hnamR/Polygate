import { agentPolicy } from './state';
import { validateAgentFilesPolicy } from './agent-policy';

export const MAX_AGENT_FILES = 8;
export const MAX_AGENT_FILE_BYTES = 10 * 1024 * 1024;
export type AgentFile = { name: string; mime: string; data: string; source: { type: 'inline' } };

// OpenCode 2.2.5 PromptInput takes URIs; projected Prompt.FileAttachment records carry bytes instead.
export const engineFiles = (files: AgentFile[]) => files.map(f => ({ name: f.name, uri: `data:${f.mime};base64,${f.data}`, source: f.source }));
// Returned names are optional and source may describe a file URI. Re-sending uses the returned bytes, never that path.
export function fromEngineFiles(value: unknown): AgentFile[] {
  if (!Array.isArray(value)) return [];
  return value.flatMap(f => typeof f?.mime === 'string' && typeof f?.data === 'string'
    ? [{ name: typeof f.name === 'string' && f.name.trim() ? f.name : 'Attached file', mime: f.mime.toLowerCase(), data: f.data, source: { type: 'inline' as const } }]
    : []);
}

// Only inline bytes are accepted from the dashboard, never a client-supplied URL or local file path.
export function agentFiles(value: unknown): AgentFile[] {
  const check = validateAgentFilesPolicy(value, agentPolicy);
  if (!check.ok) throw new Error(check.error);
  const items = Array.isArray(value) ? value : [];
  return check.normalized.map((meta, i) => ({ name: meta.name, mime: meta.mime, data: items[i].data, source: { type: 'inline' } }));
}
