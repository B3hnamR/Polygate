import type {ProviderBridge} from '../native-transform';
import {nativeString} from './policy';

export function messagesToWebPrompt(messages: any[], bridge?: ProviderBridge): string {
  if (bridge) return nativeString(bridge, { op: "prompt", messages });
  const lines: string[] = [];
  for (const m of messages || []) {
    if (!m || typeof m !== 'object') continue;
    const role = String(m.role || 'user');
    let content = '';
    if (typeof m.content === 'string') {
      content = m.content;
    } else if (Array.isArray(m.content)) {
      content = m.content
        .map((part: any) => (typeof part?.text === 'string' ? part.text : ''))
        .filter(Boolean)
        .join('\n');
    }
    if (!content.trim()) continue;
    if (role === 'system') lines.push(`[system]\n${content}`);
    else if (role === 'assistant') lines.push(`[assistant]\n${content}`);
    else lines.push(content);
  }
  return lines.join('\n\n').trim() || 'Hello';
}
