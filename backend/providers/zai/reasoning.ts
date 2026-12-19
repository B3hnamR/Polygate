import prompts from './guidance.json';
export type Glm54ReasoningPolicy = {
  enabled?: boolean;
  maxEffort?: 'low' | 'high' | 'max';
  thinkingHistory?: 'follow_client' | 'clear' | 'preserve';
  discussBeforeDiverging?: boolean;
  executionPacing?: boolean;
};

export const DEFAULT_GLM54_REASONING = { enabled: false, maxEffort: 'high', thinkingHistory: 'follow_client', discussBeforeDiverging: false, executionPacing: false } as const;

export const DISCUSS_BEFORE_DIVERGING = prompts.DISCUSS_BEFORE_DIVERGING;

export const EXECUTION_PACING = prompts.EXECUTION_PACING;

export function applyReasoningPolicy(out: any, source: any, policy: Glm54ReasoningPolicy, normalize: (source: any) => 'low' | 'high' | 'max') {
  if (policy.enabled) {
    const requested = source.output_config?.effort ?? source.reasoning_effort ?? source.reasoningEffort ?? source.reasoning?.effort;
    const reqLow = typeof requested === 'string' ? requested.trim().toLowerCase() : requested;
    const disabled = source.enable_thinking === false || source.reasoning?.enabled === false || [false, 'off', 'disabled'].includes(source.thinking?.type) || ['none', 'off', 'disabled'].includes(reqLow);
    const levels = ['low', 'high', 'max'];
    const wanted = disabled ? 'low' : normalize({ reasoning_effort: reqLow === 'light' ? 'low' : reqLow === 'ultra' ? 'max' : reqLow });
    out.output_config = { ...out.output_config, effort: levels[Math.min(levels.indexOf(wanted), levels.indexOf(policy.maxEffort ?? 'high'))] };
    out.thinking = { ...out.thinking, type: 'enabled' };
    for (const key of ['enable_thinking', 'reasoning', 'reasoning_effort', 'reasoningEffort']) delete out[key];
    if (policy.thinkingHistory && policy.thinkingHistory !== 'follow_client') out.thinking.clear_thinking = policy.thinkingHistory === 'clear';
  }
}

export function applyReasoningGuidance(out: any, policy: Glm54ReasoningPolicy, harness: boolean) {
  const instructions = [...out.system.map((block: any) => String(block.text || ''))];
  for (const message of out.messages || []) {
    if (message.role !== 'system' && message.role !== 'developer') continue;
    instructions.push(...(typeof message.content === 'string' ? [message.content] : (message.content || []).map((block: any) => String(block?.text || ''))));
  }
  for (const prompt of [policy.discussBeforeDiverging && DISCUSS_BEFORE_DIVERGING, policy.executionPacing && EXECUTION_PACING]) {
    if (!prompt || instructions.some(text => text.includes(prompt))) continue;
    if (harness) out.system[out.system.length - 1].text += '\n\n' + prompt;
    else out.system.push({ type: 'text', text: prompt });
  }
}
