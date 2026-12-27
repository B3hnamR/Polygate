import {transform,type ProviderBridge} from '../native-transform';
import prompts from '../../../shared/zai/prompts.json';
import {chatMessages,annotateMessages} from './messages';
import { applyReasoningPolicy, applyReasoningGuidance, type Glm54ReasoningPolicy } from './reasoning';

// The ZCode 4.2.0 app's own three-block system envelope (zcode_bootstrap.py). Fingerprinted byte-for-byte upstream.
export const ZCODE_IDENTITY = prompts.ZCODE_IDENTITY;
export const ZCODE_HARNESS = prompts.ZCODE_HARNESS;
export const ZCODE_OUTPUT_STYLE = prompts.ZCODE_OUTPUT_STYLE;

export function effort(body: any): 'low' | 'high' | 'max' {
  const raw = String(body.output_config?.effort ?? body.reasoning_effort ?? body.reasoningEffort ?? body.reasoning?.effort ?? 'high').toLowerCase();
  const mapped = ({ none: 'low', off: 'low', disabled: 'low', minimal: 'low', low: 'low', medium: 'high', high: 'high', xhigh: 'max', extra: 'max', max: 'max' } as const)[raw as 'low'];
  if (!mapped) throw new Error('Reasoning effort must be low, medium, high, max, or none.');
  return mapped;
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

export function requestBody(chat:any, wireModel:string, cap:number, harness:boolean, policy:Glm54ReasoningPolicy, nativeAnthropic?:any, bridge?:ProviderBridge) {
  if (bridge) {
    const native = !!nativeAnthropic && typeof nativeAnthropic === 'object';
    const checks = native ? {n:chat.n,logprobs:chat.logprobs,top_logprobs:chat.top_logprobs} : undefined;
    const source = native ? nativeAnthropic : chat;
    const invalid = () => Error('Invalid native Z.ai generation request.');
    const {payload} = transform({
      kind:'zai', model:wireModel, chat:{source,checks,native,cap,harness,policy},
    },bridge,invalid) ?? {};
    if (typeof payload?.invalid === 'string') throw Error(payload.invalid);
    const out = payload?.body;
    if (out?.model !== wireModel || out.stream !== true || 'account' in out || 'account_id' in out
      || !Array.isArray(out.messages) || !Array.isArray(out.system) || out.system[0]?.text !== ZCODE_IDENTITY
      || !Number.isSafeInteger(out.max_tokens) || out.max_tokens < 1 || out.max_tokens > cap) throw invalid();
    return out;
  }
  const source = nativeAnthropic || chat;
  if (chat.n != null && (!Number.isInteger(chat.n) || chat.n !== 1)) throw new Error('Only n=1 is supported.');
  if (chat.logprobs != null && chat.logprobs !== false) throw new Error('logprobs is not supported.');
  if (chat.top_logprobs != null) throw new Error('top_logprobs is not supported.');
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
    const messages = chatMessages(chat);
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

  annotateMessages(out.messages, true);
  out.stream = true;
  return out;
}
