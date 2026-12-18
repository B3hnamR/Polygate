import { createHash, randomBytes } from 'node:crypto';

export const DEFAULT_CONTEXT_BODY_BYTES = 196608;
export const DEFAULT_DESKTOP_SYSTEM = "You are a helpful AI assistant. Answer the user's request directly.";

const DESKTOP_CHAT_KEYS = new Set([
  'model',
  'messages',
  'tools',
  'tool_choice',
  'parallel_tool_calls',
  'max_tokens',
  'max_completion_tokens',
  'temperature',
  'top_p',
  'stop',
  'stream',
  'stream_options',
  'store',
  'seed',
  'service_tier',
  'reasoning_effort',
  'prompt_cache_key',
]);

const FIT_MIN_SHRINK = 512;

export function effectiveContextWindow(modelId: string, rawContext: number): number {
  const lower = modelId.trim().toLowerCase();
  let cap = 320000;
  if (lower === 'mimo-2.6-flash' || lower.endsWith('/mimo-2.6-flash')) cap = 140000;
  else if (lower === 'glyph-cluster' || lower.endsWith('/glyph-cluster')) cap = 256000;
  if (rawContext > 0) return Math.min(rawContext, cap);
  return cap;
}

function toolCallIdOf(v: any): string {
  if (!v || typeof v !== 'object') return '';
  if (typeof v.id === 'string' && v.id) return v.id;
  if (typeof v.call_id === 'string' && v.call_id) return v.call_id;
  return '';
}

function isSystemLike(role: unknown): boolean {
  return role === 'system' || role === 'developer';
}

/**
 * Drops orphaned `tool` responses whose preceding assistant `tool_calls` entry
 * was trimmed away, and removes assistant `tool_calls` that no longer have any
 * matching following `tool` result.
 */
export function sanitizeChatToolPairs(msgs: any[]): any[] {
  const stage1: any[] = [];
  let active = new Set<string>();
  const keptToolIds = new Set<string>();

  for (const item of msgs) {
    if (!item || typeof item !== 'object') {
      stage1.push(item);
      active = new Set();
      continue;
    }
    const role = item.role;
    if (role === 'assistant') {
      active = new Set();
      if (Array.isArray(item.tool_calls)) {
        for (const tc of item.tool_calls) {
          const id = toolCallIdOf(tc);
          if (id) active.add(id);
        }
      }
      stage1.push(item);
    } else if (role === 'tool') {
      const id = typeof item.tool_call_id === 'string' ? item.tool_call_id : '';
      if (!id || !active.has(id)) continue;
      active.delete(id);
      keptToolIds.add(id);
      stage1.push(item);
    } else {
      if (!isSystemLike(role)) active = new Set();
      stage1.push(item);
    }
  }

  return stage1.flatMap(item => {
    if (!item || typeof item !== 'object' || item.role !== 'assistant' || !Array.isArray(item.tool_calls)) {
      return [item];
    }
    const filteredCalls = item.tool_calls.filter((tc: any) => {
      const id = toolCallIdOf(tc);
      return id ? keptToolIds.has(id) : false;
    });
    if (filteredCalls.length === item.tool_calls.length) return [item];
    const next: Record<string, any> = { ...item };
    if (filteredCalls.length > 0) next.tool_calls = filteredCalls;
    else delete next.tool_calls;
    if (filteredCalls.length === 0 && next.content == null) next.content = '';
    return [next];
  });
}

function contentBytes(m: any): number {
  return m && typeof m.content === 'string' ? Buffer.byteLength(m.content, 'utf8') : 0;
}

function shrinkMessage(m: any, cap: number): boolean {
  if (!m || typeof m !== 'object' || typeof m.content !== 'string') return false;
  const s = m.content;
  const suffixMax = 48;
  const cut = Math.max(FIT_MIN_SHRINK, cap - suffixMax);
  if (Buffer.byteLength(s, 'utf8') <= cut + suffixMax) return false;
  // Slice safely at UTF-16 code unit boundary without splitting surrogate pairs.
  let approxChars = Math.min(s.length, cut);
  while (approxChars > 0 && Buffer.byteLength(s.slice(0, approxChars), 'utf8') > cut) {
    approxChars = Math.floor(approxChars * 0.9);
  }
  if (approxChars > 0 && s.charCodeAt(approxChars - 1) >= 0xd800 && s.charCodeAt(approxChars - 1) <= 0xdbff) {
    approxChars--;
  }
  const droppedBytes = Buffer.byteLength(s, 'utf8') - Buffer.byteLength(s.slice(0, approxChars), 'utf8');
  const next = `${s.slice(0, approxChars)}\n...[gateway: ${droppedBytes} bytes truncated]`;
  if (Buffer.byteLength(next, 'utf8') >= Buffer.byteLength(s, 'utf8')) return false;
  m.content = next;
  return true;
}

function largestShrinkable(msgs: any[]): number {
  let best = -1;
  let bestLen = 0;
  for (let i = 0; i < msgs.length - 1; i++) {
    const m = msgs[i];
    if (!m || typeof m !== 'object' || isSystemLike(m.role)) continue;
    const n = contentBytes(m);
    if (n > FIT_MIN_SHRINK && n > bestLen) {
      best = i;
      bestLen = n;
    }
  }
  if (best >= 0 || msgs.length === 0) return best;
  const last = msgs[msgs.length - 1];
  if (last && typeof last === 'object' && contentBytes(last) > FIT_MIN_SHRINK) {
    return msgs.length - 1;
  }
  return -1;
}

export function compactChatBody(
  payload: Record<string, any>,
  limitBytes: number,
): { payload: Record<string, any>; bytes: number; changed: boolean; dropped: number; truncated: number } {
  const initialJson = JSON.stringify(payload);
  const beforeBytes = Buffer.byteLength(initialJson, 'utf8');
  if (limitBytes <= 0 || beforeBytes <= limitBytes) {
    return { payload, bytes: beforeBytes, changed: false, dropped: 0, truncated: 0 };
  }
  const rawMsgs = payload.messages;
  if (!Array.isArray(rawMsgs) || rawMsgs.length < 2) {
    return { payload, bytes: beforeBytes, changed: false, dropped: 0, truncated: 0 };
  }

  const overheadJson = JSON.stringify({ ...payload, messages: [] });
  const overhead = Buffer.byteLength(overheadJson, 'utf8') + 256;
  const budget = limitBytes - overhead;
  if (budget < FIT_MIN_SHRINK * 2) {
    return { payload, bytes: beforeBytes, changed: false, dropped: 0, truncated: 0 };
  }

  const costs = rawMsgs.map(m => Buffer.byteLength(JSON.stringify(m), 'utf8') + 1);
  let headEnd = 0;
  while (headEnd < rawMsgs.length && isSystemLike(rawMsgs[headEnd]?.role)) headEnd++;
  if (headEnd < rawMsgs.length) headEnd++;

  let used = 0;
  for (let i = 0; i < headEnd; i++) used += costs[i];

  let tailStart = rawMsgs.length;
  while (tailStart > headEnd && used + costs[tailStart - 1] <= budget) {
    used += costs[tailStart - 1];
    tailStart--;
  }
  if (tailStart === rawMsgs.length) tailStart = rawMsgs.length - 1;
  if (tailStart < headEnd) tailStart = headEnd;

  const dropped = tailStart - headEnd;
  let out: any[] = rawMsgs.slice(0, headEnd).map(m => (m && typeof m === 'object' ? { ...m } : m));
  if (dropped > 0) {
    out.push({
      role: 'user',
      content: `[gateway] Earlier conversation trimmed (${dropped} messages omitted) to fit the upstream context window.`,
    });
  }
  out.push(...rawMsgs.slice(tailStart).map(m => (m && typeof m === 'object' ? { ...m } : m)));
  out = sanitizeChatToolPairs(out);

  let next = { ...payload, messages: out };
  let encoded = JSON.stringify(next);
  let afterBytes = Buffer.byteLength(encoded, 'utf8');
  let truncated = 0;

  while (afterBytes > limitBytes && truncated < 64) {
    const idx = largestShrinkable(out);
    if (idx < 0) break;
    const cur = contentBytes(out[idx]);
    const excess = afterBytes - limitBytes;
    let target = cur - excess - 64;
    if (target > Math.floor(limitBytes / 3)) target = Math.floor(limitBytes / 3);
    if (target >= cur - 64) target = Math.floor(cur / 2);
    if (!shrinkMessage(out[idx], target)) break;
    truncated++;
    next = { ...payload, messages: out };
    encoded = JSON.stringify(next);
    afterBytes = Buffer.byteLength(encoded, 'utf8');
  }

  if (afterBytes > limitBytes || afterBytes >= beforeBytes) {
    return { payload, bytes: beforeBytes, changed: false, dropped: 0, truncated: 0 };
  }
  return { payload: next, bytes: afterBytes, changed: true, dropped, truncated };
}

export function hasSystemMessage(msgs: unknown[]): boolean {
  return msgs.some(m => !!m && typeof m === 'object' && isSystemLike((m as any).role));
}

export function ensureSystemMessage(payload: Record<string, any>, prompt = DEFAULT_DESKTOP_SYSTEM): { payload: Record<string, any>; inserted: boolean } {
  if (!Array.isArray(payload.messages) || payload.messages.length === 0) {
    return { payload, inserted: false };
  }
  if (hasSystemMessage(payload.messages)) {
    return { payload, inserted: false };
  }
  return {
    payload: {
      ...payload,
      messages: [{ role: 'system', content: prompt || DEFAULT_DESKTOP_SYSTEM }, ...payload.messages],
    },
    inserted: true,
  };
}

export function chatBodyFallback(payload: Record<string, any>, prompt = DEFAULT_DESKTOP_SYSTEM): Record<string, any> | null {
  if (!Array.isArray(payload.messages) || payload.messages.length === 0) return null;
  const strict: Record<string, any> = {};
  for (const [k, v] of Object.entries(payload)) {
    if (DESKTOP_CHAT_KEYS.has(k)) strict[k] = v;
  }
  strict.stream = payload.stream !== false;
  return ensureSystemMessage(strict, prompt).payload;
}

export function isDesktopShape400(status: number, bodyText: string, parsedCode?: string): boolean {
  if (status !== 400) return false;
  if (parsedCode === 'invalid_request_error') return true;
  const lower = bodyText.toLowerCase();
  return lower.includes('not one deepai code sends') || lower.includes('this request cannot be accepted');
}

export class ShapeMemory {
  private readonly ttlMs: number;
  private readonly maxEntries: number;
  private readonly map = new Map<string, number>();

  constructor(ttlMs = 10 * 60_000, maxEntries = 1024) {
    this.ttlMs = ttlMs;
    this.maxEntries = maxEntries;
  }

  private hashKey(clientKeyId: string): string {
    if (!clientKeyId) return '';
    return createHash('sha256').update(clientKeyId).digest('hex').slice(0, 12);
  }

  needed(clientKeyId: string, now = Date.now()): boolean {
    const k = this.hashKey(clientKeyId);
    if (!k) return false;
    const until = this.map.get(k);
    if (until === undefined) return false;
    if (now > until) {
      this.map.delete(k);
      return false;
    }
    return true;
  }

  mark(clientKeyId: string, now = Date.now()) {
    const k = this.hashKey(clientKeyId);
    if (!k) return;
    if (this.map.size >= this.maxEntries) {
      for (const [key, until] of this.map) {
        if (now > until) this.map.delete(key);
      }
      if (this.map.size >= this.maxEntries) this.map.clear();
    }
    this.map.set(k, now + this.ttlMs);
  }

  clear() {
    this.map.clear();
  }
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
export function chatToResponsesPayload(chat: Record<string, any>, modelId: string): Record<string, any> {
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
export async function responsesToChatSse(upstream: Response, modelId: string): Promise<Response> {
  const ctype = (upstream.headers.get('content-type') || '').toLowerCase();
  const id = `chatcmpl-${randomBytes(8).toString('hex')}`;
  const created = Math.floor(Date.now() / 1000);
  const baseHead = { id, object: 'chat.completion.chunk', created, model: modelId };

  if (!ctype.includes('text/event-stream')) {
    const rawText = await upstream.text().catch(() => '');
    let data: any = null;
    try { data = JSON.parse(rawText); } catch { data = null; }
    if (!data || typeof data !== 'object') {
      return new Response(rawText, { status: upstream.status, headers: new Headers(upstream.headers) });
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
  headers.set('content-type', 'text/event-stream; charset=utf-8');
  return new Response(upstream.body.pipeThrough(ts), { status: upstream.status, headers });
}
