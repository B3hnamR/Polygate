import {randomBytes} from 'node:crypto';
import {GatewayError} from '../../queue';
import {transform,type ProviderBridge} from '../native-transform';

export function isSystemLike(role: unknown): boolean {
  return role === 'system' || role === 'developer';
}

function extractSystemText(msgs: any[]): { instructions: string; rest: any[] } {
  const sys: string[] = [];
  const rest: any[] = [];
  for (const m of msgs) {
    if (m && isSystemLike(m.role) && rest.length === 0) {
      if (typeof m.content === 'string' && m.content.trim()) sys.push(m.content);
      else if (Array.isArray(m.content)) {
        const joined = m.content.map((p: any) => (typeof p?.text === 'string' ? p.text : '')).filter(Boolean).join('\n');
        if (joined.trim()) sys.push(joined);
      }
    } else {
      rest.push(m);
    }
  }
  return { instructions: sys.join('\n\n'), rest };
}

function chatContentToResponsesContent(content: unknown, role: string): any {
  const textType = role === 'assistant' ? 'output_text' : 'input_text';
  if (typeof content === 'string') return [{ type: textType, text: content }];
  if (!Array.isArray(content)) return [];
  const out: any[] = [];
  for (const part of content) {
    if (!part || typeof part !== 'object') continue;
    if (typeof part.text === 'string' && (part.type === 'text' || part.type === 'input_text' || part.type === 'output_text')) {
      out.push({ type: textType, text: part.text });
    } else if (part.type === 'image_url') {
      const url = typeof part.image_url === 'string' ? part.image_url : part.image_url?.url;
      if (url) out.push({ type: 'input_image', image_url: url });
    } else if (part.type === 'input_image' && part.image_url) {
      out.push({ type: 'input_image', image_url: part.image_url });
    }
  }
  return out;
}

/**
 * Converts Polygate's internal Chat Completions payload into DeepAI `/deepai_code/responses` request format.
 */
export function chatToResponsesPayload(chat: Record<string, any>, modelId: string,bridge?:ProviderBridge): Record<string, any> {
  if(bridge){
    const invalid=()=>new GatewayError('Invalid native DeepAI request.',502);
    const {payload}=transform({kind:'deepai',model:modelId,chat},bridge,invalid)??{};
    if(payload?.model!==modelId||payload?.stream!==true||payload?.store!==false||!Array.isArray(payload?.input))throw invalid();
    return payload;
  }
  const msgs = Array.isArray(chat.messages) ? chat.messages : [];
  const { instructions, rest } = extractSystemText(msgs);
  const input: any[] = [];

  for (const m of rest) {
    if (!m || typeof m !== 'object') continue;
    const role = String(m.role || 'user');
    if (role === 'tool') {
      input.push({
        type: 'function_call_output',
        call_id: m.tool_call_id || m.id || '',
        output: typeof m.content === 'string' ? m.content : JSON.stringify(m.content ?? ''),
      });
      continue;
    }
    if (role === 'assistant' && Array.isArray(m.tool_calls) && m.tool_calls.length > 0) {
      const contentParts = chatContentToResponsesContent(m.content, 'assistant');
      if (contentParts.length > 0) {
        input.push({ type: 'message', role: 'assistant', content: contentParts });
      }
      for (const tc of m.tool_calls) {
        input.push({
          type: 'function_call',
          call_id: tc?.id || tc?.call_id || `call_${randomBytes(6).toString('hex')}`,
          name: tc?.function?.name || tc?.name || '',
          arguments: typeof tc?.function?.arguments === 'string' ? tc.function.arguments : JSON.stringify(tc?.function?.arguments ?? {}),
        });
      }
      continue;
    }
    input.push({
      type: 'message',
      role: isSystemLike(role) ? 'developer' : role,
      content: chatContentToResponsesContent(m.content, role),
    });
  }

  const out: Record<string, any> = {
    model: modelId,
    input,
    stream: true,
    store: false,
  };
  if (instructions) out.instructions = instructions;
  if (typeof chat.temperature === 'number') out.temperature = chat.temperature;
  if (typeof chat.top_p === 'number') out.top_p = chat.top_p;
  if (typeof chat.max_output_tokens === 'number') out.max_output_tokens = chat.max_output_tokens;
  else if (typeof chat.max_completion_tokens === 'number') out.max_output_tokens = chat.max_completion_tokens;
  else if (typeof chat.max_tokens === 'number') out.max_output_tokens = chat.max_tokens;
  if (typeof chat.reasoning_effort === 'string' && chat.reasoning_effort) {
    out.reasoning = { effort: chat.reasoning_effort };
  }
  if (typeof chat.parallel_tool_calls === 'boolean') out.parallel_tool_calls = chat.parallel_tool_calls;

  if (Array.isArray(chat.tools) && chat.tools.length > 0) {
    out.tools = chat.tools.map((t: any) => {
      if (t?.type === 'function' && t.function) {
        return {
          type: 'function',
          name: t.function.name,
          ...(t.function.description ? { description: t.function.description } : {}),
          ...(t.function.parameters ? { parameters: t.function.parameters } : {}),
        };
      }
      return t;
    });
    if (chat.tool_choice !== undefined) {
      const tc = chat.tool_choice;
      if (typeof tc === 'string') out.tool_choice = tc;
      else if (tc && typeof tc === 'object' && tc.type === 'function' && tc.function?.name) {
        out.tool_choice = { type: 'function', name: tc.function.name };
      } else {
        out.tool_choice = tc;
      }
    }
  }
  return out;
}
