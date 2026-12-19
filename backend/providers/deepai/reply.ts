import {replyConverter} from './native-reply';
import type {ProviderBridge} from '../native-transform';
import {randomBytes} from 'node:crypto';

function responsesUsageToChatUsage(u: any) {
  if (!u || typeof u !== 'object') return undefined;
  const prompt = Number(u.input_tokens ?? u.prompt_tokens ?? 0);
  const completion = Number(u.output_tokens ?? u.completion_tokens ?? 0);
  const total = Number(u.total_tokens ?? prompt + completion);
  return {
    prompt_tokens: prompt,
    completion_tokens: completion,
    total_tokens: total,
    ...(u.input_tokens_details?.cached_tokens != null ? { prompt_tokens_details: { cached_tokens: u.input_tokens_details.cached_tokens } } : {}),
    ...(u.output_tokens_details?.reasoning_tokens != null ? { completion_tokens_details: { reasoning_tokens: u.output_tokens_details.reasoning_tokens } } : {}),
  };
}

/**
 * Translates an upstream `/deepai_code/responses` SSE or JSON response into
 * OpenAI Chat Completions SSE chunks so Polygate's unified streaming pipeline
 * handles Chat, Responses, Anthropic, and Completions clients transparently.
 */
export async function responsesToChatSse(upstream: Response, modelId: string,bridge?:ProviderBridge): Promise<Response> {
  const ctype = (upstream.headers.get('content-type') || '').toLowerCase();
  const id = `chatcmpl-${randomBytes(8).toString('hex')}`;
  const created = Math.floor(Date.now() / 1000);
  const baseHead = { id, object: 'chat.completion.chunk', created, model: modelId };

  const convert=bridge?replyConverter(baseHead,bridge):undefined;
  if (!ctype.includes('text/event-stream')) {
    const rawText = await upstream.text().catch(() => '');
    let data: any = null;
    try { data = JSON.parse(rawText); } catch { data = null; }
    if (!data || typeof data !== 'object') {
      return new Response(rawText, { status: upstream.status, headers: new Headers(upstream.headers) });
    }
    if(convert){
      const {chunks}=convert('json',data);
      const text=chunks.map(c=>'data: '+JSON.stringify(c)+'\n\n').join('')+'data: [DONE]\n\n';
      return new Response(text,{status:upstream.status,headers:{'content-type':'text/event-stream; charset=utf-8'}});
    }
    const chunks: any[] = [];
    const output: any[] = Array.isArray(data.output) ? data.output : [];
    let toolIdx = 0;
    let sawTool = false;
    for (const item of output) {
      if (!item || typeof item !== 'object') continue;
      if (item.type === 'reasoning') {
        const txt = Array.isArray(item.summary) ? item.summary.map((s: any) => s?.text || '').join('') : '';
        if (txt) chunks.push({ ...baseHead, choices: [{ index: 0, delta: { role: 'assistant', reasoning_content: txt }, finish_reason: null }] });
      } else if (item.type === 'message') {
        const txt = Array.isArray(item.content) ? item.content.map((c: any) => c?.text || '').join('') : '';
        if (txt) chunks.push({ ...baseHead, choices: [{ index: 0, delta: { role: 'assistant', content: txt }, finish_reason: null }] });
      } else if (item.type === 'function_call') {
        sawTool = true;
        chunks.push({
          ...baseHead,
          choices: [{
            index: 0,
            delta: {
              role: 'assistant',
              tool_calls: [{
                index: toolIdx++,
                id: item.call_id || item.id || `call_${randomBytes(6).toString('hex')}`,
                type: 'function',
                function: { name: item.name || '', arguments: item.arguments || '' },
              }],
            },
            finish_reason: null,
          }],
        });
      }
    }
    if (!chunks.length && typeof data.output_text === 'string' && data.output_text) {
      chunks.push({ ...baseHead, choices: [{ index: 0, delta: { role: 'assistant', content: data.output_text }, finish_reason: null }] });
    }
    chunks.push({ ...baseHead, choices: [{ index: 0, delta: {}, finish_reason: sawTool ? 'tool_calls' : 'stop' }] });
    const usage = responsesUsageToChatUsage(data.usage);
    if (usage) chunks.push({ ...baseHead, choices: [], usage });
    const text = chunks.map(c => `data: ${JSON.stringify(c)}\n\n`).join('') + 'data: [DONE]\n\n';
    return new Response(text, { status: upstream.status, headers: { 'content-type': 'text/event-stream; charset=utf-8' } });
  }

  if (!upstream.body) {
    return upstream;
  }

  const encoder = new TextEncoder();
  const decoder = new TextDecoder();
  let scan = '';
  let sentRole = false;
  let sawTool = false;
  let finished = false;
  let sentDone = false;
  let sawError = false;
  let toolIdxByItem = new Map<string, number>();
  let nextToolIdx = 0;

  const emitChunk = (controller: TransformStreamDefaultController<Uint8Array>, obj: any) => {
    controller.enqueue(encoder.encode(`data: ${JSON.stringify(obj)}\n\n`));
  };

  const handleEvent = (controller: TransformStreamDefaultController<Uint8Array>, raw: string) => {
    if (!raw) return;
    if(convert){
      let data=null;
      if(raw!=='[DONE]')try{data=JSON.parse(raw);}catch{return;}
      const batch=convert(raw==='[DONE]'?'done':'event',data);
      for(const chunk of batch.chunks)emitChunk(controller,chunk);
      if(batch.done)controller.enqueue(encoder.encode('data: [DONE]\n\n'));
      return;
    }
    if (raw === '[DONE]') {
      if (sawError) return;
      if (!finished) {
        finished = true;
        emitChunk(controller, { ...baseHead, choices: [{ index: 0, delta: {}, finish_reason: sawTool ? 'tool_calls' : 'stop' }] });
      }
      if (!sentDone) {
        sentDone = true;
        controller.enqueue(encoder.encode('data: [DONE]\n\n'));
      }
      return;
    }
    let obj: any;
    try { obj = JSON.parse(raw); } catch { return; }
    const type = String(obj?.type || '');
    if (type === 'response.output_text.delta' && typeof obj.delta === 'string') {
      const delta: any = { content: obj.delta };
      if (!sentRole) { delta.role = 'assistant'; sentRole = true; }
      emitChunk(controller, { ...baseHead, choices: [{ index: 0, delta, finish_reason: null }] });
    } else if (type === 'response.reasoning_summary_text.delta' && typeof obj.delta === 'string') {
      const delta: any = { reasoning_content: obj.delta };
      if (!sentRole) { delta.role = 'assistant'; sentRole = true; }
      emitChunk(controller, { ...baseHead, choices: [{ index: 0, delta, finish_reason: null }] });
    } else if (type === 'response.output_item.added' && obj.item?.type === 'function_call') {
      sawTool = true;
      const itemId = String(obj.item.id || obj.item.call_id || `idx_${nextToolIdx}`);
      const idx = nextToolIdx++;
      toolIdxByItem.set(itemId, idx);
      const delta: any = {
        tool_calls: [{
          index: idx,
          id: obj.item.call_id || obj.item.id || `call_${randomBytes(6).toString('hex')}`,
          type: 'function',
          function: { name: obj.item.name || '', arguments: '' },
        }],
      };
      if (!sentRole) { delta.role = 'assistant'; sentRole = true; }
      emitChunk(controller, { ...baseHead, choices: [{ index: 0, delta, finish_reason: null }] });
    } else if (type === 'response.function_call_arguments.delta' && typeof obj.delta === 'string') {
      const idx = toolIdxByItem.get(String(obj.item_id || '')) ?? 0;
      emitChunk(controller, {
        ...baseHead,
        choices: [{ index: 0, delta: { tool_calls: [{ index: idx, function: { arguments: obj.delta } }] }, finish_reason: null }],
      });
    } else if (type === 'response.completed' || type === 'response.incomplete') {
      if (!finished) {
        finished = true;
        const finishReason = sawTool ? 'tool_calls' : (type === 'response.incomplete' ? 'length' : 'stop');
        emitChunk(controller, { ...baseHead, choices: [{ index: 0, delta: {}, finish_reason: finishReason }] });
      }
      const usage = responsesUsageToChatUsage(obj.response?.usage);
      if (usage) emitChunk(controller, { ...baseHead, choices: [], usage });
      if (!sentDone) {
        sentDone = true;
        controller.enqueue(encoder.encode('data: [DONE]\n\n'));
      }
    } else if (type === 'response.failed' || type === 'error' || obj?.error) {
      sawError = true;
      finished = true;
      emitChunk(controller, { error: obj.response?.error || obj.error || { message: obj.message || 'Upstream responses error' } });
    }
  };

  const ts = new TransformStream<Uint8Array, Uint8Array>({
    transform(chunk, controller) {
      scan = (scan + decoder.decode(chunk, { stream: true })).replace(/\r\n/g, '\n');
      let pos: number;
      while ((pos = scan.indexOf('\n\n')) >= 0) {
        const block = scan.slice(0, pos);
        scan = scan.slice(pos + 2);
        const dataLines = block.split('\n').filter(l => l.startsWith('data:'));
        if (dataLines.length) {
          handleEvent(controller, dataLines.map(l => l.slice(5).replace(/^ /, '')).join('\n'));
        }
      }
    },
    flush(controller) {
      scan += decoder.decode();
      if (scan.trim()) {
        const dataLines = scan.split('\n').filter(l => l.startsWith('data:'));
        if (dataLines.length) {
          handleEvent(controller, dataLines.map(l => l.slice(5).replace(/^ /, '')).join('\n'));
        }
      }
      if (finished && !sentDone && !sawError) {
        sentDone = true;
        controller.enqueue(encoder.encode('data: [DONE]\n\n'));
      }
    },
  });

  const headers = new Headers(upstream.headers);
  headers.delete('content-length');
  headers.delete('content-encoding');
  headers.set('content-type', 'text/event-stream; charset=utf-8');
  return new Response(upstream.body.pipeThrough(ts), { status: upstream.status, headers });
}
