export function zaiUsage(usage: any) {
  const n = (v: unknown) => (typeof v === 'number' && Number.isFinite(v) && v >= 0 ? v : undefined);
  const cacheRead = n(usage?.cache_read_input_tokens), cacheCreate = n(usage?.cache_creation_input_tokens), input = n(usage?.input_tokens), completion = n(usage?.output_tokens), thinking = n(usage?.thinking_tokens);
  const prompt = input !== undefined || cacheRead !== undefined || cacheCreate !== undefined ? (input ?? 0) + (cacheRead ?? 0) + (cacheCreate ?? 0) : undefined;
  if (prompt !== undefined || completion !== undefined) {
    return {
      ...(prompt !== undefined ? { prompt_tokens: prompt, prompt_tokens_details: { cached_tokens: cacheRead ?? 0 } } : {}),
      ...(completion !== undefined ? { completion_tokens: completion, ...(thinking !== undefined ? { completion_tokens_details: { reasoning_tokens: thinking } } : {}) } : {}),
      ...(prompt !== undefined && completion !== undefined ? { total_tokens: prompt + completion } : {}),
    };
  }
}

export const isOverload = (status: number, code: string) => status === 529 || code === '1305' || code === 'overloaded_error';
export function streamFailure(event: any, providerLabel = 'Z.ai') {
  const error = event.error || event;
  const code = String(error.code || error.type || 'api_error');
  return Object.assign(new Error(`${providerLabel}: ${error.message || 'the stream reported an error'} (code ${code})`), {
    retryable: isOverload(0, code) || ['api_error', 'server_error', 'internal_server_error'].includes(code),
  });
}

export function referenceFeed(model:string,initialId:string,created:number,includeUsage:boolean,providerLabel:string){
  let id=initialId;
  const tools = new Map<number, number>(), empty = new Set<number>();
  const usage: any = {};
  const chunk = (delta: any, finishReason: string | null = null) => ({ id, object: 'chat.completion.chunk', created, model, choices: [{ index: 0, delta, finish_reason: finishReason }], ...(includeUsage ? { usage: null } : {}) });
  const mergeUsage = (u: any) => {
    if (!u || typeof u !== 'object') return;
    for (const [k, v] of Object.entries(u)) if (typeof v === 'number' && Number.isFinite(v) && v >= 0) usage[k] = v;
  };
  const feed = (e: any, out: (o: any) => void) => {
    switch (e?.type) {
      case 'message_start': if (e.message?.id) id = 'chatcmpl-' + String(e.message.id).replace(/^chatcmpl-/, ''); mergeUsage(e.message?.usage); out(chunk({ role: 'assistant', content: '' })); break;
      case 'content_block_start': {
        const b = e.content_block || {};
        if (b.type === 'tool_use') {
          const n = tools.size; tools.set(e.index, n);
          const init = b.input && Object.keys(b.input).length ? JSON.stringify(b.input) : '';
          if (!init) empty.add(e.index);
          out(chunk({ tool_calls: [{ index: n, id: b.id, type: 'function', function: { name: b.name, arguments: init } }] }));
        } else if (b.text) out(chunk({ content: b.text }));
        else if (b.thinking) out(chunk({ reasoning_content: b.thinking, reasoning: b.thinking }));
        break;
      }
      case 'content_block_delta': {
        const d = e.delta || {};
        if (d.type === 'text_delta') out(chunk({ content: d.text || '' }));
        else if (d.type === 'thinking_delta') out(chunk({ reasoning_content: d.thinking || '', reasoning: d.thinking || '' }));
        else if (d.type === 'input_json_delta' && tools.has(e.index)) {
          if (d.partial_json) empty.delete(e.index);
          out(chunk({ tool_calls: [{ index: tools.get(e.index), function: { arguments: d.partial_json || '' } }] }));
        }
        break;
      }
      case 'content_block_stop': if (empty.delete(e.index)) out(chunk({ tool_calls: [{ index: tools.get(e.index), function: { arguments: '{}' } }] })); break;
      case 'message_delta': {
        mergeUsage(e.usage);
        const stop = e.delta?.stop_reason;
        if (stop) out(chunk({}, ({ end_turn: 'stop', stop_sequence: 'stop', max_tokens: 'length', tool_use: 'tool_calls', refusal: 'content_filter' } as any)[stop] || 'stop'));
        break;
      }
      case 'message_stop': {

        const counters = zaiUsage(usage);
        if (includeUsage && counters) out({ id, object: 'chat.completion.chunk', created, model, choices: [], usage: counters });
        break;
      }
      case 'error': throw streamFailure(e, providerLabel);
    }
  };
  return feed;
}
