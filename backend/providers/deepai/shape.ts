import {transform,type ProviderBridge} from '../native-transform';
import {isSystemLike} from './request';
export {chatToResponsesPayload} from './request';
export {responsesToChatSse} from './reply';
import { createHash } from 'node:crypto';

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
  bridge?: ProviderBridge,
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
  if (bridge) {
    const invalid = () => Error('Invalid native DeepAI compaction');
    const chat = { messages: rawMsgs, limit: Math.floor(limitBytes), overhead: overhead - 256, costs };
    const { payload: result } = transform({ kind: 'deepai-compact', model: '', chat }, bridge, invalid) ?? {};
    const unchanged = { payload, bytes: beforeBytes, changed: false, dropped: 0, truncated: 0 };
    if (result?.changed === false) return unchanged;
    if (result?.changed !== true || !Array.isArray(result.messages)
      || result.messages.length > rawMsgs.length
      || !Number.isSafeInteger(result.dropped) || result.dropped < 0 || result.dropped >= rawMsgs.length
      || !Number.isSafeInteger(result.truncated) || result.truncated < 0 || result.truncated > 64) throw invalid();
    const next = { ...payload, messages: result.messages };
    // Always check the actual worker serialization before applying bodyCapMode.
    const bytes = Buffer.byteLength(JSON.stringify(next), 'utf8');
    if (bytes > limitBytes || bytes >= beforeBytes) return unchanged;
    return { payload: next, bytes, changed: true, dropped: result.dropped, truncated: result.truncated };
  }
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
