import {transform,type ProviderBridge} from '../native-transform';

function blocks(content: any): any[] {
  if (content == null) return [];
  if (typeof content === 'string') return content ? [{ type: 'text', text: content }] : [];
  if (!Array.isArray(content)) throw new Error('Message content must be text or a list of parts.');
  return content.flatMap((part: any) => {
    const kind = part?.type;
    if (kind === 'text' || kind === 'input_text') return [{ type: 'text', text: String(part.text ?? '') }];
    if (kind === 'image_url') {
      const url = typeof part.image_url === 'string' ? part.image_url : part.image_url?.url;
      if (typeof url !== 'string') throw new Error('image_url.url must be a string.');
      if (!url.startsWith('data:')) return [{ type: 'image', source: { type: 'url', url } }];
      const comma = url.indexOf(','), head = url.slice(5, comma);
      if (comma < 0 || !head.includes(';base64')) throw new Error('Images must be base64 data URLs.');
      return [{ type: 'image', source: { type: 'base64', media_type: head.split(';')[0], data: url.slice(comma + 1) } }];
    }
    if (['image', 'tool_use', 'tool_result', 'thinking', 'redacted_thinking'].includes(kind)) return [structuredClone(part)];
    throw new Error(`Unsupported content part: ${kind}.`);
  });
}

function imageMarker(block: any): string {
  const source = block?.source || {};
  if (source.type === 'url' && source.url) return `[Image: source: ${source.url}]`;
  const media = String(source.media_type || 'image/png');
  return `[Image: source: image.${media.split('/').pop()}]`;
}

export function annotateMessages(messages: any[], cacheControl = true, bridge?: ProviderBridge) {
  if (bridge) {
    const invalid = () => Error('Invalid native Z.ai annotations.');
    const {payload} = transform({kind:'zai-annotate',model:'',chat:{messages,cache:cacheControl}},bridge,invalid) ?? {};
    if (!Array.isArray(payload?.messages) || payload.messages.length !== messages.length
      || payload.messages.some((m:any,i:number) => m?.role !== messages[i]?.role)) throw invalid();
    for (let i=0;i<messages.length;i++) messages[i]=payload.messages[i];
    return;
  }
  let lastUser: any = null;
  for (const message of messages) {
    if (!message || typeof message !== 'object') continue;
    if (message.role === 'user') lastUser = message;
    if (!Array.isArray(message.content)) continue;
    const annotated: any[] = [];
    for (let i = 0; i < message.content.length; i++) {
      const block = message.content[i];
      annotated.push(block);
      if (block?.type === 'image') {
        const next = message.content[i + 1];
        if (!(next?.type === 'text' && String(next.text || '').startsWith('[Image: source:'))) {
          annotated.push({ type: 'text', text: imageMarker(block) });
        }
      }
    }
    message.content = annotated;
  }
  if (!cacheControl || !lastUser) return;
  if (typeof lastUser.content === 'string' && lastUser.content) lastUser.content = [{ type: 'text', text: lastUser.content }];
  if (Array.isArray(lastUser.content) && lastUser.content.length) {
    const tail = lastUser.content[lastUser.content.length - 1];
    if (tail && typeof tail === 'object' && !tail.cache_control) tail.cache_control = { type: 'ephemeral' };
  }
}

export function chatMessages(chat: any, bridge?: ProviderBridge): any[] {
  if (bridge) {
    const invalid = () => Error('Invalid native Z.ai messages.');
    const {payload} = transform({kind:'zai-blocks',model:'',chat:{messages:chat.messages}},bridge,invalid) ?? {};
    if (typeof payload?.invalid === 'string') throw Error(payload.invalid);
    const rows = payload?.messages;
    if (!Array.isArray(rows) || !rows.some(row => row?.role === 'user' || row?.role === 'assistant')
      || rows.some(row => !['system','user','assistant'].includes(row?.role) || !Array.isArray(row.content) || !row.content.length)) throw invalid();
    return rows;
  }
  const messages: any[] = [];
  for (const m of chat.messages || []) {
    let role = m.role;
    let content = blocks(m.content);
    if (role === 'system' || role === 'developer') {
      if (content.some(b => b.type !== 'text')) throw new Error('System messages must be text.');
      if (content.length) messages.push({ role: 'system', content });
      continue;
    }
    if (role === 'tool') {
      content = [{ type: 'tool_result', tool_use_id: m.tool_call_id, content }];
      role = 'user';
    } else if (role === 'assistant') {
      for (const call of m.tool_calls || []) {
        let input: any = call.function?.arguments || '{}';
        try { input = typeof input === 'string' ? JSON.parse(input || '{}') : input; } catch { throw new Error('Tool call arguments must be valid JSON.'); }
        content.push({ type: 'tool_use', id: call.id, name: call.function?.name, input });
      }
    }
    if (role !== 'user' && role !== 'assistant') throw new Error(`Unsupported message role: ${role}.`);
    if (!content.length) continue;
    const last = messages[messages.length - 1];
    if (last?.role === role) last.content.push(...content);
    else messages.push({ role, content });
  }
  if (!messages.some(m => m.role === 'user' || m.role === 'assistant')) throw new Error('At least one user or assistant message is required.');
  return messages;
}
