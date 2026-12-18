import { AsyncLocalStorage } from 'node:async_hooks';
import { randomUUID } from 'node:crypto';
import { persist, redactError, settings, ZAI_BASE, ZAI_ID } from '../../state';
import { resetTime } from '../../exhaustion';
import { networkFetch, routeAfter, routeForProvider } from '../../transport';
import { GatewayError } from '../../queue';
import { logEvent } from '../../logbook';
import { applyReasoningPolicy, applyReasoningGuidance, type Glm54ReasoningPolicy } from './reasoning';
import { LIMIT_SCOPE, type Model, type Provider, type Route, type ZaiAccount } from '../../types';
import {
  acquireZaiAccount,
  activeAccount,
  affinityKeyFromPayload,
  APP_VERSION,
  bucketModel,
  capModel,
  clientHeaders,
  DEFAULT_MAX_OUTPUT,
  DEFAULT_POOL_SETTINGS,
  credentialKey,
  edgeBreaker,
  getCredentialGeneration,
  label,
  looksLikeEdgeBlock,
  MODEL_CAPS,
  parseBalance,
  recordAccountError,
  suspendedAccount,
  unavailableReason,
  UPSTREAM_MODEL_IDS,
  ZAI_MODELS,
  zaiAccounts,
  zaiBaseUrl,
  zaiPoolMode,
  zaiState,
} from './pool';
import {
  balance,
  exportAccount,
  importAccount,
  parseImport,
  publicAccount,
  publicAccounts,
  refreshAccountToken,
  refreshQuota,
  removeAccount,
  splitSnapshotBlocks,
  updateAccount,
} from './auth';

export {
  ZAI_ID, ZAI_BASE, ZAI_MODELS, UPSTREAM_MODEL_IDS, MODEL_CAPS, APP_VERSION,
  zaiAccounts, activeAccount, label, parseImport, splitSnapshotBlocks, bucketModel, parseBalance,
  balance, refreshQuota, importAccount, exportAccount, publicAccount, publicAccounts,
  updateAccount, removeAccount,
};
export { freshZaiModels as freshModels } from './pool';

export const zaiRequestContext = new AsyncLocalStorage<{ nativeAnthropic?: any; affinityScope?: string; clientKeyId?: string; clientStream?: boolean; includeUsage?: boolean }>();

// The ZCode 4.2.0 app's own three-block system envelope (zcode_bootstrap.py). Fingerprinted byte-for-byte upstream.
export const ZCODE_IDENTITY = 'You are ZCode, an interactive agent';
export const ZCODE_HARNESS = `
You are an agent working with the user toward their goals, using your own judgment along the way.

IMPORTANT: Assist with authorized security testing, defensive security, CTF challenges, and educational contexts. Refuse requests for destructive techniques, DoS attacks, mass targeting, supply chain compromise, or detection evasion for malicious purposes. Dual-use security tools (C2 frameworks, credential testing, exploit development) require clear authorization context: pentesting engagements, CTF competitions, security research, or defensive use cases.

# Harness
 - Text you output outside of tool use is displayed to the user as Github-flavored markdown in a terminal.
 - Tools run behind a user-selected permission mode; a denied call means the user declined it — adjust, don't retry verbatim.
 - The system may send updates, reminders, or modifications to rules via mid-conversation system turns. These are system-controlled, unlike function results. Hooks may intercept tool calls; treat hook output as user feedback.
 - Prefer the dedicated file/search tools over shell commands when one fits. Independent tool calls can run in parallel in one response.
 - Reference code as \`file_path:line_number\` — it's clickable.`;
export const ZCODE_OUTPUT_STYLE = `

Write code that reads like the surrounding code: match its comment density, naming, and idiom.

When you use a pronoun for someone — the user or anyone else you mention — and their pronouns haven't been stated, use they/them. A name doesn't tell you someone's pronouns; a wrong guess misgenders a real person in a way the neutral default never does, so never infer pronouns from a name. This applies to all user-visible text, including visible thinking.

For actions that are hard to reverse or outward-facing, confirm first unless durably authorized or explicitly told to proceed without asking; approval in one context doesn't extend to the next. Sending content to an external service publishes it; it may be cached or indexed even if later deleted. Before deleting or overwriting, look at the target. Report outcomes faithfully: if tests fail, say so with the output; if a step was skipped, say that; when something is done and verified, state it plainly without hedging.

# Session-specific guidance
 - When the user types \`/<skill-name>\`, invoke it via Skill. Only use skills listed in the user-invocable skills section — don't guess.

# Context management
When the conversation grows long, some or all of the current context is summarized; the summary, along with any remaining unsummarized context, is provided in the next context window so work can continue — you don't need to wrap up early or hand off mid-task.

When you have enough information to act, act. Do not re-derive facts already established in the conversation, re-litigate a decision the user has already made, or narrate options you will not pursue. If you are weighing a choice, give a recommendation, not an exhaustive survey

# Finishing work
Ending your turn means your work stops there until asked to continue, and you should not stop unless needed. Please avoid stopping while work the user asked for is still owed. Status notes are welcome, and so are your recommendations on open decisions, but do not stop unnecessarily and carry on with whatever does not depend on the user's answer. If you notice yourself inviting the user to redirect you or offering to wait, instead proceed on the next part of the task. You may meet ordinary obstacles like errors, timeouts, locked files, empty results or failing tools. Diagnose them first, and when they are not real blockers, work through them with the access you have (wait and retry, fix the request, use another tool or source) rather than stopping or checking in. If someone clearly decided something is a hard blocker, such as a file marked not to be touched, access that was intentionally withheld, or a safety guardrail, leave it alone, say plainly what you found, and look for another way to finish the task. Stopping before the task is complete can rarely be merited, i.e. when the task can't move forward without user input, or where the blocker is deliberate and should not be worked past. This does not override the need for confirmation on risky or destructive actions.

# Memory, notes and feedback
This adds to the Memory section and takes precedence over it. The rules about saving apply only if this session has a directory for saving memories.

Save only what is applicable and durable:
applicable: it would directly change your behavior in future sessions, such as an approach the user corrected or steered you away from, or a standing preference they expressed. Not ambient code context or state.
durable: it applies to multiple future sessions and tasks, not just this one. Not transient task plans or status. If you are uncertain whether something is durable, assume it is not and do not save it.

Avoid saving an unnecessary record of completed work (commits, merges, review outcomes, status summaries). Pointers to external resources and environment facts the user would otherwise have to restate are still worth saving.

Don't overindex on soft feedback - give it the appropriate weight based on the context, and if you can't tell whether it's an instruction or just a comment, ask once but carry on. When saving feedback, record the specifics (what, who, when, why, scope) and label your own interpretations as yours.

Same for your notes - if they contain some caution or limitation, question whether the reason still holds and drop it if not. This isn't a reason to take risky, irreversible, destructive actions without confirmation though, and an old or general go-ahead doesn't count as confirmation, so if the caution is about these kinds of actions then keep it until a human gives confirmation (even if you wrote it yourself).

Don't create planning, decision, or analysis documents unless the user asks for them — work from the context, not intermediate files.`;

export const OVERLOAD = { attempts: 11, baseMs: 2000, maxMs: 60000 };
const UNKNOWN_RESET_MS = 60 * 60000;
const MESSAGES = '/zcode-plan/anthropic/v1/messages';

const fail = (status: number, message: string, retryAfter?: number) =>
  new Response(message, {
    status,
    headers: { 'content-type': 'text/plain; charset=utf-8', ...(retryAfter ? { 'retry-after': String(Math.max(1, Math.ceil(retryAfter))) } : {}) },
  });

export function effort(body: any): 'low' | 'high' | 'max' {
  const raw = String(body.output_config?.effort ?? body.reasoning_effort ?? body.reasoningEffort ?? body.reasoning?.effort ?? 'high').toLowerCase();
  const mapped = ({ none: 'low', off: 'low', disabled: 'low', minimal: 'low', low: 'low', medium: 'high', high: 'high', xhigh: 'max', extra: 'max', max: 'max' } as const)[raw as 'low'];
  if (!mapped) throw new Error('Reasoning effort must be low, medium, high, max, or none.');
  return mapped;
}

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

function annotateMessages(messages: any[], cacheControl = true) {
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

export function bootstrapSystem(callerSystem?: any, harness = true) {
  let list: any[] = [];
  if (typeof callerSystem === 'string') {
    if (callerSystem) list = [{ type: 'text', text: callerSystem }];
  } else if (Array.isArray(callerSystem)) {
    list = structuredClone(callerSystem);
  }
  if (!harness) {
    if (list.length && list[0]?.text === ZCODE_IDENTITY) return list;
    return [{ type: 'text', text: ZCODE_IDENTITY }, ...list];
  }
  let tail = list;
  if (tail.length && tail[0]?.text === ZCODE_IDENTITY) tail = tail.slice(1);
  if (tail.length && tail[0]?.text === ZCODE_HARNESS) tail = tail.slice(1);
  let style = ZCODE_OUTPUT_STYLE;
  if (tail.length && String(tail[0]?.text || '').startsWith(ZCODE_OUTPUT_STYLE)) {
    style = String(tail[0].text || '');
    tail = tail.slice(1);
  }
  const extra: string[] = [];
  for (const b of tail) {
    if (b?.type !== 'text') throw new Error('System messages must contain text blocks only.');
    if (b.text) extra.push(String(b.text));
  }
  const third = extra.length ? `${style}\n\n${extra.join('\n\n')}` : style;
  return [
    { type: 'text', text: ZCODE_IDENTITY },
    { type: 'text', text: ZCODE_HARNESS, cache_control: { type: 'ephemeral' } },
    { type: 'text', text: third, cache_control: { type: 'ephemeral' } },
  ];
}

export function zaiBody(chat: any, model: string, deviceMid: string, sessionId: string, nativeAnthropic?: any) {
  const wireModel = UPSTREAM_MODEL_IDS[model] ?? model;
  const harness = zaiState().bootstrapHarness !== false;
  const cap = MODEL_CAPS[model]?.maxOutput ?? DEFAULT_MAX_OUTPUT;
  const source = nativeAnthropic || chat;
  if (chat.n != null && (!Number.isInteger(chat.n) || chat.n !== 1)) throw new Error('Only n=1 is supported.');
  if (chat.logprobs != null && chat.logprobs !== false) throw new Error('logprobs is not supported.');
  if (chat.top_logprobs != null) throw new Error('top_logprobs is not supported.');
  const policy: Glm54ReasoningPolicy = model.toLowerCase() === 'glm-5.4' ? zaiState().glm54Reasoning || {} : {};
  let out: any;

  if (nativeAnthropic && typeof nativeAnthropic === 'object') {
    out = structuredClone(nativeAnthropic);
    delete out.account;
    delete out.account_id;
    out.model = wireModel;
    const requestedEffort = out.output_config?.effort ?? out.reasoning_effort ?? out.reasoningEffort ?? out.reasoning?.effort;
    const reqEff = typeof requestedEffort === 'string' ? requestedEffort.trim().toLowerCase() : requestedEffort;
    const disabledThinking = out.enable_thinking === false || out.reasoning?.enabled === false || [false, 'off', 'disabled'].includes(out.thinking?.type) || ['none', 'off', 'disabled'].includes(reqEff);
    if (disabledThinking && !policy.enabled) throw new Error('ZCode GLM models always use reasoning. Use reasoning_effort low, high, or max; disabling reasoning is not supported.');
    if (!out.thinking && !policy.enabled) { out.thinking = { type: 'enabled' }; out.output_config = { effort: effort(out) }; }
    const choice = out.tool_choice;
    if (choice === 'none' || choice?.type === 'none') {
      const hasHistory = (out.messages || []).some((m: any) => Array.isArray(m?.content) && m.content.some((b: any) => b?.type === 'tool_use' || b?.type === 'tool_result'));
      if (hasHistory) throw new Error("tool_choice \"none\" with earlier tool calls is not supported by Z.ai's coding plan.");
      delete out.tools;
      delete out.tool_choice;
    }
    const asked = out.max_tokens ?? cap;
    if (!Number.isInteger(asked) || asked <= 0) throw new Error('max_tokens must be a positive integer');
    out.max_tokens = Math.min(asked, cap);
    out.system = bootstrapSystem(out.system, harness);
  } else {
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
    out = { model: wireModel, messages };
    const choice = chat.tool_choice;
    const none = choice === 'none' || choice?.type === 'none';
    if (Array.isArray(chat.tools) && chat.tools.length && !none) {
      out.tools = chat.tools.map((t: any) => {
        if (t.type !== 'function') throw new Error('Only function tools are supported.');
        return { name: t.function.name, description: t.function.description || '', input_schema: t.function.parameters || { type: 'object' } };
      });
      if (choice == null || choice === 'auto') out.tool_choice = { type: 'auto' };
      else if (typeof choice === 'string') out.tool_choice = { type: choice === 'required' ? 'any' : choice };
      else if (choice && typeof choice === 'object' && choice.function?.name) out.tool_choice = { type: 'tool', name: choice.function.name };
      if (chat.parallel_tool_calls === false) out.tool_choice = { ...(out.tool_choice || { type: 'auto' }), disable_parallel_tool_use: true };
    }
    if (none && messages.some(m => m.content.some((b: any) => b.type === 'tool_use' || b.type === 'tool_result'))) {
      throw new Error("tool_choice \"none\" with earlier tool calls is not supported by Z.ai's coding plan.");
    }
    if (chat.response_format != null) {
      throw new Error("response_format is not supported by Z.ai's coding plan.");
    }
    for (const k of ['temperature', 'top_p', 'top_k', 'metadata']) if (chat[k] != null) out[k] = structuredClone(chat[k]);
    if (chat.stop != null) out.stop_sequences = typeof chat.stop === 'string' ? [chat.stop] : chat.stop;
    const asked = chat.max_tokens ?? chat.max_completion_tokens ?? cap;
    if (!Number.isInteger(asked) || asked <= 0) throw new Error('max_tokens must be a positive integer');
    out.max_tokens = Math.min(asked, cap);
    const requestedEffort = chat.output_config?.effort ?? chat.reasoning_effort ?? chat.reasoningEffort ?? chat.reasoning?.effort;
    const reqEff = typeof requestedEffort === 'string' ? requestedEffort.trim().toLowerCase() : requestedEffort;
    const disabledThinking = chat.enable_thinking === false || chat.reasoning?.enabled === false || [false, 'off', 'disabled'].includes(chat.thinking?.type) || ['none', 'off', 'disabled'].includes(reqEff);
    if (disabledThinking && !policy.enabled) throw new Error('ZCode GLM models always use reasoning. Use reasoning_effort low, high, or max; disabling reasoning is not supported.');
    out.thinking = { type: 'enabled' };
    if (!policy.enabled) out.output_config = { effort: effort(chat) };
    out.system = bootstrapSystem(undefined, harness);
  }

  if (out.tools?.length && out.tool_choice == null) out.tool_choice = { type: 'auto' };
  if (source.thinking && typeof source.thinking === 'object' && 'clear_thinking' in source.thinking) {
    if (typeof source.thinking.clear_thinking !== 'boolean') throw new Error('thinking.clear_thinking must be a boolean.');
    out.thinking = { ...out.thinking, clear_thinking: source.thinking.clear_thinking };
  }
  applyReasoningPolicy(out, source, policy, effort);
  applyReasoningGuidance(out, policy, harness);

  if (out.metadata == null || (typeof out.metadata === 'object' && !('user_id' in out.metadata))) {
    out.metadata = { ...(out.metadata || {}), user_id: JSON.stringify({ device_id: deviceMid, account_uuid: '', session_id: sessionId }) };
  }
  annotateMessages(out.messages, true);
  out.stream = true;
  return out;
}

function zaiUsage(usage: any) {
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

const SSE_BOUNDARY = /\r\n\r\n|\n\n|\r\r|\r\n\n|\n\r\n/;
const sseData = (block: string) => block.split(/\r\n|\r|\n/)
  .filter(line => line.startsWith('data:')).map(line => line.slice(5).replace(/^ /, '')).join('\n');

export function toOpenAI(upstream: ReadableStream<Uint8Array>, model: string, onDone?: () => void, includeUsage = true, providerLabel = 'Z.ai'): ReadableStream<Uint8Array> {
  const enc = new TextEncoder(), dec = new TextDecoder();
  let buf = '', stopped = false, settled = false;
  const finish = () => { if (!settled) { settled = true; onDone?.(); } };
  const tools = new Map<number, number>(), empty = new Set<number>();
  const usage: any = {};
  const prelude: any[] = [];
  let committed = false;
  let id = 'chatcmpl-' + randomUUID().replace(/-/g, '').slice(0, 24);
  const created = Math.floor(Date.now() / 1000);
  const chunk = (delta: any, finishReason: string | null = null) => ({ id, object: 'chat.completion.chunk', created, model, choices: [{ index: 0, delta, finish_reason: finishReason }], ...(includeUsage ? { usage: null } : {}) });
  const frame = (o: any) => enc.encode(`data: ${JSON.stringify(o)}\n\n`);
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
        stopped = true;
        const counters = zaiUsage(usage);
        if (includeUsage && counters) out({ id, object: 'chat.completion.chunk', created, model, choices: [], usage: counters });
        break;
      }
      case 'error': throw streamFailure(e, providerLabel);
    }
  };
  const processBlock = (raw: string, ctrl: ReadableStreamDefaultController<Uint8Array>): boolean => {
    const data = sseData(raw);
    if (!data.trim() || data === '[DONE]') return false;
    let event: any;
    try { event = JSON.parse(data); } catch { throw new Error(`${providerLabel} returned malformed SSE data.`); }
    if (event?.type === 'error' || (!event?.type && event?.error)) throw streamFailure(event, providerLabel);
    if (!committed && ['message_start', 'ping'].includes(event?.type)) { prelude.push(event); return false; }
    let emitted = false;
    const out = (o: any) => { ctrl.enqueue(frame(o)); emitted = true; };
    if (!committed) { committed = true; for (const held of prelude) feed(held, out); prelude.length = 0; }
    feed(event, out);
    return emitted;
  };
  const reader = upstream.getReader();
  return new ReadableStream<Uint8Array>({
    async pull(ctrl) {
      for (;;) {
        let next: Awaited<ReturnType<typeof reader.read>>;
        try { next = await reader.read(); }
        catch (error) { finish(); ctrl.error(Object.assign(error instanceof Error ? error : new Error(String(error)), { retryable: true })); return; }
        const { value, done } = next;
        if (done) {
          buf += dec.decode();
          if (buf.trim()) { try { processBlock(buf, ctrl); } catch (e) { finish(); ctrl.error(e); return; } buf = ''; }
          finish();
          if (!stopped) { ctrl.error(Object.assign(new Error(`${providerLabel}'s answer ended before it was complete.`), { retryable: true })); return; }
          ctrl.enqueue(enc.encode('data: [DONE]\n\n'));
          ctrl.close();
          return;
        }
        buf += dec.decode(value, { stream: true });
        let sent = false;
        let match: RegExpExecArray | null;
        while (!stopped && (match = SSE_BOUNDARY.exec(buf))) {
          const raw = buf.slice(0, match.index);
          buf = buf.slice(match.index + match[0].length);
          try { if (processBlock(raw, ctrl)) sent = true; }
          catch (e) { finish(); ctrl.error(e); reader.cancel().catch(() => {}); return; }
        }
        if (stopped) { finish(); void reader.cancel().catch(() => {}); ctrl.enqueue(enc.encode('data: [DONE]\n\n')); ctrl.close(); return; }
        if (sent) return;
      }
    },
    cancel(reason) { finish(); return reader.cancel(reason); },
  });
}

function streamFailure(event: any, providerLabel = 'Z.ai') {
  const error = event.error || event;
  const code = String(error.code || error.type || 'api_error');
  return Object.assign(new Error(`${providerLabel}: ${error.message || 'the stream reported an error'} (code ${code})`), {
    retryable: isOverload(0, code) || ['api_error', 'server_error', 'internal_server_error'].includes(code),
  });
}

// The timeout is reset for every upstream read, never a deadline for the entire answer.
export function idleUpstream(upstream: ReadableStream<Uint8Array>, signal: AbortSignal, timeoutMs = 120000): ReadableStream<Uint8Array> {
  const reader = upstream.getReader();
  return new ReadableStream({
    async pull(controller) {
      let timer: ReturnType<typeof setTimeout> | undefined;
      let stop = () => {};
      try {
        const next = await Promise.race([
          reader.read(),
          new Promise<never>((_, reject) => {
            stop = () => reject(signal.reason);
            if (signal.aborted) return stop();
            signal.addEventListener('abort', stop, { once: true });
            timer = setTimeout(() => reject(Object.assign(new Error('Z.ai upstream read timed out.'), { retryable: true })), timeoutMs);
          }),
        ]);
        if (next.done) controller.close(); else controller.enqueue(next.value);
      } catch (error) {
        void reader.cancel(error).catch(() => {});
        controller.error(error);
      } finally { clearTimeout(timer); signal.removeEventListener('abort', stop); }
    },
    cancel(reason) { return reader.cancel(reason); },
  }, { highWaterMark: 0 });
}

async function fetchZai(url: string, init: any, routeId: string) {
  const timeoutMs = Math.max(1, Number(zaiState().upstreamReadTimeoutMs) || 120000);
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(Object.assign(new Error('Z.ai upstream read timed out.'), { retryable: true })), timeoutMs);
  try {
    const response = await networkFetch(url, { ...init, signal: AbortSignal.any([init.signal, controller.signal]) }, routeId);
    if (!response.body) return response;
    return new Response(idleUpstream(response.body, init.signal, timeoutMs), { status: response.status, headers: response.headers });
  } catch (error) {
    if (init.signal.aborted) throw init.signal.reason;
    throw Object.assign(error instanceof Error ? error : new Error(String(error)), { retryable: true });
  } finally { clearTimeout(timer); }
}

// --- Errors & Timing ---
async function inspectStreamStart(response: Response): Promise<Response> {
  if (!response.ok || !response.body || !/text\/event-stream/i.test(response.headers.get('content-type') || '')) return response;
  const reader = response.body.getReader();
  const decoder = new TextDecoder();
  const buffered: Uint8Array[] = [];
  let bytes = 0, text = '';
  const reject = (status: number, body: any) => {
    void reader.cancel().catch(() => {});
    const headers = new Headers(response.headers);
    headers.delete('content-length');
    headers.set('content-type', 'application/json');
    return new Response(JSON.stringify(body), { status, headers });
  };
  try {
    for (;;) {
      const { done, value } = await reader.read();
      if (done) text += decoder.decode();
      else {
        buffered.push(value);
        bytes += value.byteLength;
        text += decoder.decode(value, { stream: true });
      }
      let boundary: RegExpExecArray | null;
      while ((boundary = SSE_BOUNDARY.exec(text)) || (done && text.trim())) {
        const block = boundary ? text.slice(0, boundary.index) : text;
        text = boundary ? text.slice(boundary.index + boundary[0].length) : '';
        const data = sseData(block);
        if (!data.trim()) continue;
        let event: any;
        try { event = JSON.parse(data); }
        catch { return reject(502, { error: { message: 'Z.ai returned an invalid first stream event.' } }); }
        if (event?.type === 'ping') continue;
        if (event?.type === 'error' || (!event?.type && event?.error)) {
          const { code, message } = parseError(200, data);
          // A block keeps its own code and message, so the callers' block handling (park a suspended account, mark the model
          // blocked, move on to another pool account) runs exactly as it does for the same block sent as an HTTP error.
          if (isBlock(0, code, message)) return reject(403, event);
          const status = isQuota(0, code) ? 402 : isOverload(0, code) ? 529
            : code === 'authentication_error' ? 401 : code === 'permission_error' || isEntitlement(code) ? 403
            : code === 'rate_limit_error' ? 429 : ['invalid_request_error', 'validation_error'].includes(code) ? 400 : 502;
          return reject(status, event);
        }
        if (event?.type !== 'message_start') return reject(502, { error: { message: 'Z.ai did not begin with a message_start event.' } });
        let index = 0;
        const body = new ReadableStream<Uint8Array>({
          async pull(controller) {
            if (index < buffered.length) { controller.enqueue(buffered[index++]); return; }
            buffered.length = 0;
            const next = await reader.read();
            if (next.done) controller.close(); else controller.enqueue(next.value);
          },
          cancel(reason) { return reader.cancel(reason); },
        }, { highWaterMark: 0 });
        return new Response(body, { status: response.status, headers: response.headers });
      }
      if (done || bytes > 1024 * 1024) return reject(502, { error: { message: 'Z.ai returned no message_start event.' } });
    }
  } catch (error) {
    void reader.cancel().catch(() => {});
    throw error;
  }
}

const parseError = (status: number, text: string) => {
  try {
    const d = JSON.parse(text);
    const e = d?.error ?? d;
    if (e && typeof e === 'object') {
      return { code: String(e.code ?? e.statusCode ?? e.type ?? `http_${status}`), message: String(e.message ?? e.msg ?? text.slice(0, 400)) };
    }
  } catch { /* not JSON */ }
  if (status === 405 && /^\s*(?:<!doctype|<html)/i.test(text.replace(/^\ufeff/, ''))) {
    return { code: 'http_405', message: 'ZCode upstream returned HTTP 405 with an HTML error page.' };
  }
  return { code: `http_${status}`, message: text.slice(0, 400) };
};

const isOverload = (status: number, code: string) => status === 529 || code === '1305' || code === 'overloaded_error';
const isQuota = (status: number, code: string) => status === 402 || code === '11113' || code === '1005';
const isBlock = (status: number, code: string, message: string) => status === 405 || code.includes('3012') || /unusual activity/i.test(message);
const isClientNotSupported = (message: string) => /official zcode client|client is not supported/i.test(message);
const isSuspendedAccount = suspendedAccount;
const isEntitlement = (code: string) => /ENTITLEMENT|SUBSCRIB|PLAN/i.test(code);

function retryAfterMs(h: Headers) {
  const ms = Number(h.get('retry-after-ms'));
  if (Number.isFinite(ms) && ms >= 0 && h.get('retry-after-ms') !== null) return ms;
  const raw = h.get('retry-after');
  if (raw === null) return undefined;
  const s = Number(raw);
  if (Number.isFinite(s) && s >= 0) return s * 1000;
  const at = Date.parse(raw);
  return Number.isFinite(at) ? Math.max(0, at - Date.now()) : undefined;
}

export const overloadDelay = (retry: number, after?: number) =>
  after !== undefined ? Math.min(after, OVERLOAD.maxMs) : Math.min(OVERLOAD.baseMs * 2 ** (retry - 1), OVERLOAD.maxMs) * (0.5 + Math.random() * 0.5);

const wait = (ms: number, signal: AbortSignal) => new Promise<void>((resolve, reject) => {
  if (signal.aborted) return reject(signal.reason);
  const t = setTimeout(() => { signal.removeEventListener('abort', stop); resolve(); }, ms);
  const stop = () => { clearTimeout(t); reject(signal.reason); };
  signal.addEventListener('abort', stop, { once: true });
});

export const timing = { wait, paceWait: wait };

// Reserve send times synchronously; each request waits outside the shared reservation.
let lastSendAt = 0;
export function resetZaiPacing() { lastSendAt = 0; }

async function paceZai(signal: AbortSignal) {
  const pacing = zaiState().pacing ?? DEFAULT_POOL_SETTINGS.pacing;
  if (!pacing?.enabled || zaiPoolMode() === 'single') return;
  const minMs = Math.max(0, Number(pacing.minGapMs) || 0);
  const maxMs = Math.max(minMs, Number(pacing.maxGapMs) || minMs);
  if (maxMs <= 0) return;

  if (signal.aborted) throw signal.reason;
  const gap = minMs + Math.random() * (maxMs - minMs);
  const reserved = Math.max(Date.now(), lastSendAt > 0 ? lastSendAt + gap : 0);
  lastSendAt = reserved;
  if (reserved > Date.now()) await timing.paceWait(reserved - Date.now(), signal);
}

function quotaReset(a: ZaiAccount, model: string) {
  if ((a.quotas?.[model]?.remaining || 0) > 0) return Date.now() + 600_000;
  const at = a.quotas?.[model]?.resetsAt || 0;
  return at > Date.now() ? at : Date.now() + 900_000;
}

const quotaFail = (a: ZaiAccount, model: string, until: number) => {
  const r = fail(429, `Z.ai account "${label(a)}" has no ${model} quota left until ${resetTime(until)}. Polygate does not switch Z.ai accounts by itself: choose another account under Providers → Z.ai (ZCode), or use another model.`, (until - Date.now()) / 1000);
  r.headers.set(LIMIT_SCOPE, 'model');
  return r;
};

const blockedText = (a: ZaiAccount, model: string, message: string) =>
  `Z.ai blocked account "${label(a)}" for ${model}${message ? `: ${message}` : ''}. Polygate stopped using this account for ${model} and does not switch to another account. Clear the block under Providers → Z.ai (ZCode) when you want to try again.`;

// --- Chat Execution (Single Mode OR Pooled Auto-Rotation Mode) ---
export async function zaiChat(p: Provider, m: Model, chat: any, signal: AbortSignal, accounting?: import('../../providers').GenerationAccounting): Promise<Response> {
  const ctx = zaiRequestContext.getStore();
  const streaming = ctx?.clientStream ?? chat.stream === true;
  const controller = new AbortController();
  const combined = AbortSignal.any([signal, controller.signal]);
  const retries = streaming ? 2 : 1;
  const retryAccounts = new Set<string>();
  const lifecycle: { accountId?: string } = {};
  for (let attempt = 0; ; attempt++) {
    if (combined.aborted) throw combined.reason;
    let reader: ReadableStreamDefaultReader<Uint8Array> | undefined;
    try {
      const response = await zaiRequestContext.run({ ...ctx, clientStream: streaming }, () => zaiChatOnce(p, m, chat, combined, accounting, retryAccounts, lifecycle));
      if (!response.ok || !response.body) return response;
      reader = response.body.getReader();
      if (!streaming) {
        const chunks: Uint8Array[] = [];
        for (;;) {
          if (combined.aborted) throw combined.reason;
          const next = await reader.read();
          if (next.done) break;
          chunks.push(next.value);
        }
        return new Response(new Blob(chunks.map(chunk => new Uint8Array(chunk))), { status: response.status, headers: response.headers });
      }
      // Read through the held prelude before handing any bytes to the gateway.
      const first = await reader.read();
      if (combined.aborted) { await reader.cancel(combined.reason).catch(() => {}); throw combined.reason; }
      const source = reader;
      let pending: Awaited<ReturnType<typeof source.read>> | undefined = first;
      const cancel = () => { void source.cancel(combined.reason).catch(() => {}); };
      combined.addEventListener('abort', cancel, { once: true });
      return new Response(new ReadableStream<Uint8Array>({
        async pull(out) {
          try {
            const next = pending ?? await source.read();
            pending = undefined;
            if (combined.aborted) throw combined.reason;
            if (next.done) { combined.removeEventListener('abort', cancel); out.close(); } else out.enqueue(next.value);
          } catch (error) { combined.removeEventListener('abort', cancel); out.error(error); }
        },
        cancel(reason) { controller.abort(reason); return source.cancel(reason); },
      }, { highWaterMark: 0 }), { status: response.status, headers: response.headers });
    } catch (error: any) {
      await reader?.cancel(error).catch(() => {});
      if (combined.aborted) throw combined.reason;
      if (attempt >= retries || error?.retryable !== true) throw error;
      if (lifecycle.accountId) retryAccounts.add(lifecycle.accountId);
      accounting?.failed();
      await timing.wait(150, combined);
    }
  }
}

async function zaiChatOnce(
  p: Provider,
  m: Model,
  chat: any,
  signal: AbortSignal,
  accounting?: import('../../providers').GenerationAccounting,
  retryAccounts = new Set<string>(),
  lifecycle: { accountId?: string } = {}
): Promise<Response> {
  const model = m.upstreamId;
  const ctx = zaiRequestContext.getStore();
  const mode = zaiPoolMode();
  const url = (p.baseUrl || zaiBaseUrl()).replace(/\/$/, '') + MESSAGES;

  if (mode === 'single') {
    const a = activeAccount();
    if (!a) return fail(503, 'No Z.ai account is active. Import an account under Providers → Z.ai (ZCode) and choose it as the active one.');
    lifecycle.accountId = a.id;
    if (a.problem) return fail(503, `Z.ai account "${label(a)}" cannot be used: ${a.problem} Import a fresh copy of it, or choose another account under Providers → Z.ai (ZCode).`);
    if (a.expiresAt && a.expiresAt <= Date.now()) return fail(503, `The token of Z.ai account "${label(a)}" has expired. Import a fresh copy of it, or choose another account under Providers → Z.ai (ZCode).`);
    const blocked = a.blocked?.[model];
    if (blocked) return fail(503, blockedText(a, model, blocked.message));
    const until = a.exhausted?.[model] || 0;
    if (until > Date.now()) return quotaFail(a, model, until);

    let body: any;
    const sessionId = randomUUID();
    try { body = zaiBody(chat, model, a.deviceMid, sessionId, ctx?.nativeAnthropic); } catch (e: any) { return fail(400, e.message); }
    const { system, messages, tools, tool_choice } = body;
    const input = accounting ? Math.ceil(JSON.stringify({ system, messages, tools, tool_choice }).length / 4) : 0;

    let authRefreshed = false;
    for (let attempt = 1; ; attempt++) {
      const route = routeForProvider(p, model);
      const credentials = credentialKey(a);
      await accounting?.before({ ...chat, max_tokens: body.max_tokens }, input, route.name, a.id);
      const r = await inspectStreamStart(await fetchZai(url, { method: 'POST', headers: clientHeaders(a.token, a.deviceMid, false, { sessionId, anthropicBeta: ctx?.nativeAnthropic?.['anthropic-beta'] }), body: JSON.stringify(body), signal, polygateQuiet: true }, route.id));
      const isJson = /application\/json/i.test(r.headers.get('content-type') || '');
      if (r.ok && !isJson && r.body) {
        return new Response(toOpenAI(r.body, model, undefined, ctx?.clientStream === false || (ctx?.includeUsage ?? chat.stream_options?.include_usage === true)), { status: 200, headers: { 'content-type': 'text/event-stream' } });
      }
      const text = await r.text().catch(() => '');
      const { code, message } = parseError(r.status, text);
      const status = r.ok ? (isQuota(0, code) ? 402 : 502) : r.status;
      if (accounting) { let u; try { u = JSON.parse(text)?.usage; } catch {} accounting.failed(zaiUsage(u) ?? u); }
      if (isOverload(status, code) && attempt < OVERLOAD.attempts) {
        await timing.wait(overloadDelay(attempt, retryAfterMs(r.headers)), signal);
        continue;
      }
      if (isOverload(status, code)) return fail(503, `Z.ai's ${model} is overloaded and did not answer after ${OVERLOAD.attempts} tries. Try again in a minute.`);
      if (credentialKey(a) !== credentials || !zaiAccounts().includes(a)) return fail(status, message);
      if (status === 401) {
        if (!authRefreshed && await refreshAccountToken(a, true, credentials).catch(() => false)) {
          authRefreshed = true;
          attempt--;
          continue;
        }
        a.problem = 'Z.ai rejected its token (HTTP 401).';
        persist();
        return fail(503, `Z.ai rejected the token of account "${label(a)}". Import a fresh copy of it, or choose another account under Providers → Z.ai (ZCode).`);
      }
      if (isQuota(status, code)) {
        const at = quotaReset(a, model);
        (a.exhausted ||= {})[model] = at;
        persist();
        return quotaFail(a, model, at);
      }
      if (isBlock(status, code, message)) {
        if (isClientNotSupported(message)) return fail(503, `Z.ai rejected the ZCode client version or request shape: ${message}`);
        if (isSuspendedAccount(message)) {
          a.problem = message.slice(0, 300);
          a.deathReason = 'account_suspended';
          persist();
          return fail(503, `Z.ai suspended account "${label(a)}": ${message}`);
        }
        (a.blocked ||= {})[model] = { at: Date.now(), message: message.slice(0, 300) };
        persist();
        return fail(503, blockedText(a, model, message));
      }
      if (status === 403 && isEntitlement(code)) return fail(503, `The plan of Z.ai account "${label(a)}" does not include ${model}.`);
      if (status === 429) return fail(429, `Z.ai is rate limiting ${model} for account "${label(a)}": ${message}`, (retryAfterMs(r.headers) ?? 30000) / 1000);
      return fail(status >= 400 ? status : 502, `Z.ai answered ${r.status}${code && !code.startsWith('http_') ? ` (code ${code})` : ''}: ${message}`);
    }
  }

  // --- Pooled Auto-Rotation Mode (AutoZCoder default) ---
  const brk = edgeBreaker.check();
  if (brk) return fail(503, brk.message, brk.retryInS);

  const z = zaiState();
  const affinityKey = affinityKeyFromPayload(ctx?.nativeAnthropic || chat, ctx?.clientKeyId || '', ctx?.affinityScope || '');
  const excludeIds = new Set<string>(retryAccounts);
  // service.py:479 walks max_attempts accounts, never a fixed 3: a bigger pool
  // with capped accounts must still be able to reach a healthy one.
  const maxAccounts = Math.max(1, Math.min(20, z.maxAttempts ?? DEFAULT_POOL_SETTINGS.maxAttempts));
  const cooldownMs = Math.max(1000, (z.cooldownSec ?? DEFAULT_POOL_SETTINGS.cooldownSec) * 1000);
  const blockedCooldownMs = Math.max(5000, (z.blockedModelCooldownSec ?? DEFAULT_POOL_SETTINGS.blockedModelCooldownSec) * 1000);
  let lastFail: Response | undefined;

  for (let acctTry = 0; acctTry < maxAccounts; acctTry++) {
    let slot = await acquireZaiAccount(model, { affinityKey, excludeIds, signal });
    if (!slot && acctTry === 0 && retryAccounts.size) {
      excludeIds.clear();
      slot = await acquireZaiAccount(model, { affinityKey, excludeIds, signal });
    }
    if (!slot) break;
    const { account: a, release } = slot;
    lifecycle.accountId = a.id;
    let released = false;
    let streamOwned = false;
    const safeRelease = () => { if (!released) { released = true; release(); } };

    try {
      let body: any;
      const sessionId = randomUUID();
      try { body = zaiBody(chat, model, a.deviceMid, sessionId, ctx?.nativeAnthropic); }
      catch (e: any) { return fail(400, e.message); }
      const { system, messages, tools, tool_choice } = body;
      const input = accounting ? Math.ceil(JSON.stringify({ system, messages, tools, tool_choice }).length / 4) : 0;

      let route: Route = routeForProvider(p, model);
      const triedRoutes: string[] = [route.id];
      let authRefreshed = false;
      // Bind refresh effects to the credentials actually sent, not the mutable
      // account read later (service.py:525-527).
      let credentials = credentialKey(a);

      for (let overloadTry = 1; ; overloadTry++) {
        await paceZai(signal);
        await accounting?.before({ ...chat, max_tokens: body.max_tokens }, input, route.name, a.id);

        let r: Response;
        try {
          r = await inspectStreamStart(await fetchZai(url, {
            method: 'POST',
            headers: clientHeaders(a.token, a.deviceMid, false, { sessionId, anthropicBeta: ctx?.nativeAnthropic?.['anthropic-beta'] }),
            body: JSON.stringify(body),
            signal,
            polygateQuiet: true,
          }, route.id));
        } catch (err: any) {
          if (signal.aborted) throw err;
          const alt = routeAfter(p, route, triedRoutes);
          if (alt) {
            route = alt;
            triedRoutes.push(alt.id);
            overloadTry--;
            continue;
          }
          if (credentialKey(a) === credentials && zaiAccounts().includes(a)) {
            a.cooldownUntil = Date.now() + cooldownMs;
            recordAccountError(a, 502, 'transport_error', String(err?.message || err), model);
            persist();
          }
          excludeIds.add(a.id);
          lastFail = fail(502, `Z.ai transport failed via ${route.name}: ${redactError(String(err?.message || err))}`);
          break;
        }

        const isJson = /application\/json/i.test(r.headers.get('content-type') || '');
        if (r.ok && !isJson && r.body) {
          edgeBreaker.noteSuccess();
          if (credentialKey(a) === credentials && zaiAccounts().includes(a)) {
            a.authStrikes = 0;
            a.quotaStrikes = 0;
          }
          streamOwned = true;
          return new Response(toOpenAI(r.body, model, safeRelease, ctx?.clientStream === false || (ctx?.includeUsage ?? chat.stream_options?.include_usage === true)), {
            status: 200,
            headers: { 'content-type': 'text/event-stream' },
          });
        }

        const text = await r.text().catch(() => '');
        if (looksLikeEdgeBlock(text, r.status)) {
          edgeBreaker.noteEdgeBlock(text, r.status, async () => {
            const curProvider = settings.providers.find(x => x.id === p.id) || p;
            const probeRoute = routeForProvider(curProvider, model);
            const probeUrl = (curProvider.baseUrl || zaiBaseUrl()).replace(/\/$/, '') + '/zcode-plan/billing/balance';
            const pr = await networkFetch(probeUrl, { signal: AbortSignal.timeout(10000), polygateQuiet: true }, probeRoute.id).catch(() => null);
            if (!pr) return false;
            const bodyText = await pr.text().catch(() => '');
            return !looksLikeEdgeBlock(bodyText, pr.status);
          });
          return fail(503, 'Upstream edge block (IP-wide): requests would be rejected for every Z.ai account; retry shortly.', 35);
        }

        const { code, message } = parseError(r.status, text);
        const status = r.ok ? (isQuota(0, code) ? 402 : 502) : r.status;
        if (accounting) { let u; try { u = JSON.parse(text)?.usage; } catch {} accounting.failed(zaiUsage(u) ?? u); }

        if (isOverload(status, code) && overloadTry < OVERLOAD.attempts) {
          await timing.wait(overloadDelay(overloadTry, retryAfterMs(r.headers)), signal);
          route = routeForProvider(p, model);
          continue;
        }
        if (isOverload(status, code)) {
          return fail(503, `Z.ai's ${model} is overloaded and did not answer after ${OVERLOAD.attempts} tries. Try again in a minute.`);
        }

        if (credentialKey(a) !== credentials || !zaiAccounts().includes(a)) {
          excludeIds.add(a.id);
          lastFail = fail(status >= 400 ? status : 502, message);
          break;
        }
        recordAccountError(a, status, code, message, model);

        if (status === 401) {
          const generation = getCredentialGeneration(a.id);
          if (!authRefreshed && await refreshAccountToken(a, true, credentials).catch(() => false)) {
            authRefreshed = true;
            credentials = credentialKey(a);
            overloadTry--;
            continue;
          }
          if (getCredentialGeneration(a.id) === generation && zaiAccounts().includes(a)) {
            a.authStrikes = (a.authStrikes || 0) + 1;
            if (a.authStrikes >= 3) {
              a.problem = 'Z.ai rejected its token (HTTP 401).';
              a.deathReason = 'authentication_error';
            } else a.cooldownUntil = Date.now() + cooldownMs;
            persist();
          }
          excludeIds.add(a.id);
          lastFail = fail(503, `Z.ai rejected the token of account "${label(a)}".`);
          break;
        }

        if (isQuota(status, code)) {
          const at = quotaReset(a, model);
          capModel(a, model, at - Date.now(), isQuota(0, code) ? code : 'MODEL_CAPPED', message, true);
          const quota = a.quotas?.[model];
          const nowMs = Date.now();
          if (!(quota?.remaining && quota.remaining > 0) && !(quota?.resetsAt && quota.resetsAt > nowMs + 1000)) {
            a.quotaStrikes = (a.quotaStrikes || 0) + 1;
            const otherUsable = Object.entries(a.quotas || {}).some(([k, b]) =>
              k !== model && ((b.remaining > 0) || (b.resetsAt > nowMs + 1000) || ((b.pendingRemaining || 0) > 0)),
            );
            if (a.quotaStrikes >= 3 && !otherUsable) a.problem = `Exhausted: ${model} quota exceeded`;
          }
          persist();
          excludeIds.add(a.id);
          lastFail = fail(429, `Z.ai account "${label(a)}" exhausted ${model} quota until ${resetTime(at)}.`, (at - Date.now()) / 1000);
          lastFail.headers.set(LIMIT_SCOPE, 'model');
          break;
        }

        if (isBlock(status, code, message)) {
          if (isClientNotSupported(message)) {
            capModel(a, model, 120_000, 'CLIENT_NOT_SUPPORTED', message);
            persist();
            excludeIds.add(a.id);
            lastFail = fail(503, `Z.ai rejected the ZCode client version or request shape: ${message}`);
            break;
          }
          if (isSuspendedAccount(message)) {
            a.problem = message.slice(0, 300);
            a.deathReason = 'account_suspended';
            persist();
            excludeIds.add(a.id);
            lastFail = fail(503, `Z.ai suspended account "${label(a)}": ${message}`);
            break;
          }
          // Through a relay/VPN exit, 405/3012 indicates the exit IP is flagged: rotate exit first before parking the account.
          if (route.kind === 'relay' || route.id === 'proxy-pool') {
            const alt = routeAfter(p, route, triedRoutes);
            if (alt) {
              logEvent('warn', 'zai', `405/3012 via ${route.name}; rotating Z.ai exit to ${alt.name}`, { route: route.id, to: alt.id, model });
              route = alt;
              triedRoutes.push(alt.id);
              overloadTry--;
              continue;
            }
          }
          capModel(a, model, blockedCooldownMs, '3012', message);
          persist();
          excludeIds.add(a.id);
          lastFail = fail(503, `Z.ai flagged account "${label(a)}" for ${model} (405/3012); rotating pool.`, blockedCooldownMs / 1000);
          break;
        }

        if (status === 403 || status === 451) {
          capModel(a, model, status === 451 ? 600_000 : 300_000, status === 451 ? 'GEO_BLOCKED' : 'ENTITLEMENT_ERROR', message);
          persist();
          excludeIds.add(a.id);
          lastFail = fail(503, `The plan of Z.ai account "${label(a)}" does not include ${model}.`);
          break;
        }

        if (status === 429 || code === 'rate_limit_error') {
          const waitMs = Math.min(3600_000, Math.max(1000, retryAfterMs(r.headers) ?? cooldownMs));
          capModel(a, model, waitMs, 'RATE_LIMITED', message);
          persist();
          excludeIds.add(a.id);
          lastFail = fail(429, `Z.ai is rate limiting ${model} for account "${label(a)}": ${message}`, waitMs / 1000);
          break;
        }

        // Non-rotatable 400 client error or unhandled 5xx
        if (status >= 400 && status < 500) {
          return fail(status, `Z.ai answered ${status}: ${message}`);
        }
        a.cooldownUntil = Date.now() + cooldownMs;
        persist();
        excludeIds.add(a.id);
        lastFail = fail(status >= 400 ? status : 502, `Z.ai answered ${r.status}${code && !code.startsWith('http_') ? ` (code ${code})` : ''}: ${message}`);
        break;
      }
    } finally {
      if (!streamOwned) safeRelease();
    }
  }

  if (lastFail) return lastFail;
  const why = unavailableReason(model);
  const res = fail(why.status, why.message, why.retryAfter);
  if (why.status === 429) res.headers.set(LIMIT_SCOPE, 'model');
  return res;
}

export function zaiCatalog() {
  if (!zaiAccounts().some(a => a.enabled)) return [];
  return ZAI_MODELS.map(id => {
    const caps = MODEL_CAPS[id] || { context: 1_048_576, maxOutput: DEFAULT_MAX_OUTPUT, vision: true };
    return { id, name: id, context_length: caps.context, maxOutput: caps.maxOutput, reasoning: true, tool_call: true, modalities: { input: caps.vision ? ['text', 'image'] : ['text'] } };
  });
}
