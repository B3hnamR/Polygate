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
