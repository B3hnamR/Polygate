export type Glm54ReasoningPolicy = {
  enabled?: boolean;
  maxEffort?: 'low' | 'high' | 'max';
  thinkingHistory?: 'follow_client' | 'clear' | 'preserve';
  discussBeforeDiverging?: boolean;
  executionPacing?: boolean;
};

export const DEFAULT_GLM54_REASONING = { enabled: false, maxEffort: 'high', thinkingHistory: 'follow_client', discussBeforeDiverging: false, executionPacing: false } as const;

export const DISCUSS_BEFORE_DIVERGING = `# Discuss Before Diverging
- Hard circuit breaker on reasoning and scouting: When a request leaves two or more plausible product, scope, or architectural interpretations:
  1. Stop simulating branches in private reasoning. State each plausible fork and its core trade-off in one sentence. Do not design implementation details, edge cases, or speculative refactors for unchosen paths.
  2. Cap pre-alignment scouting to one pass: run at most three direct file reads or one parallel read-only subagent batch to verify codebase facts before asking.
  3. Zero unrequested scope: never invent hypothetical future requirements or bundle unrelated cleanups.
- Single-turn check-in: Unless the user explicitly asks for open brainstorming, share known codebase facts in two or three sentences and resolve ambiguity in one check-in:
  - Finite choices: use the client's structured question tool if available, with two to four options and the recommended option first. Otherwise, ask one concise question in plain text.
  - Open intent: ask one concise plain-text question without steering options.
Once the user has resolved the ambiguity, act on that decision without repeating the check-in.`;

export const EXECUTION_PACING = `# Execution Pace

Match investigation depth to the task's complexity and consequences.

- For a clear, small task, take the first useful action without an extended planning phase.
- For complex work, make a short plan, then execute the next concrete step. Avoid repeatedly revising the whole plan.
- Once available evidence is sufficient to choose the next action, use a tool or produce the result. Do not enumerate unlikely branches.
- Reuse established facts. Reopen a settled decision only when new evidence contradicts it.
- Every additional investigation step should resolve a named uncertainty that could change the implementation or conclusion.
- Batch independent searches and reads when supported. Read enough relevant context to avoid repeated small lookups.
- After two unsuccessful attempts using the same approach, change the approach or explain the specific blocker.
- Run checks appropriate to the change. Repeat or broaden checks only for new changes, failures, or unresolved risks.
- Stop when the requested deliverable and completion criteria are met. Do not add unrelated cleanup or speculative improvements.
- Preserve correctness. If work remains incomplete, state exactly what remains instead of claiming success.`;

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
