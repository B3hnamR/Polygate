import { transform, type ProviderBridge } from './providers/native-transform';

export type AgentPermissionDecision = 'allow' | 'ask' | 'deny';
export type AgentPermissionRule = { action: string; resources: string[]; effect: 'allow' | 'deny' };

const ALLOWED_ACTIONS = new Set([
  'shell',
  'edit',
  'read',
  'webfetch',
  'websearch',
  'external_directory',
  'subagent',
]);
const DECISIONS = new Set<AgentPermissionDecision>(['allow', 'ask', 'deny']);

function isPlainObject(v: unknown): v is Record<string, any> {
  return !!v && typeof v === 'object' && !Array.isArray(v);
}

export function validateProjectRulePolicy(
  action: string,
  resources: string[],
  effect: string,
  bridge?: ProviderBridge,
): boolean {
  if (bridge) {
    const invalid = () => Error('Invalid native Agent permission result.');
    const result = transform({ op: 'validate_rule', action, resources, effect }, bridge, invalid);
    if (!isPlainObject(result) || typeof result.valid !== 'boolean') throw invalid();
    return result.valid;
  }
  return (
    ALLOWED_ACTIONS.has(action) &&
    resources.length > 0 &&
    resources.length <= 100 &&
    resources.every(r => Boolean(r) && r.length <= 10_000) &&
    (effect === 'allow' || effect === 'deny')
  );
}

export function decideAgentPermissionPolicy(
  input: {
    mode: string;
    action: string;
    resources: string[];
    rules: AgentPermissionRule[];
    inspections: string[];
  },
  bridge?: ProviderBridge,
): AgentPermissionDecision {
  if (bridge) {
    const invalid = () => Error('Invalid native Agent permission result.');
    const result = transform(
      {
        op: 'decide',
        mode: input.mode,
        action: input.action,
        resources: input.resources,
        rules: input.rules.map(r => ({ action: r.action, resources: r.resources, effect: r.effect })),
        inspections: input.inspections,
      },
      bridge,
      invalid,
    );
    if (!isPlainObject(result) || !DECISIONS.has(result.decision)) throw invalid();
    return result.decision;
  }
  if (
    input.mode === 'plan' &&
    (['shell', 'edit', 'subagent'].includes(input.action) || input.action.startsWith('polygate_shared_'))
  ) {
    return 'deny';
  }
  if (input.action === 'execute') return 'allow';
  if (input.mode === 'full') return 'allow';
  if (!input.resources.length) return 'ask';
  if (
    input.mode === 'rules' &&
    input.action === 'shell' &&
    input.resources.some(
      command =>
        /\b(?:powershell|pwsh)(?:\.exe)?\b[^\r\n]*\s-(?:enc(?:odedcommand)?|e|ec)\b/i.test(command) ||
        /(?:^|[\s;&|])(?:diskpart|format(?:\.com)?|bcdedit|reg(?:\.exe)?|regedit|cmdkey|vaultcmd)\b/i.test(command) ||
        /\b(?:curl|wget|Invoke-WebRequest|irm|iwr)\b[^\r\n]*\|\s*(?:sh|bash|pwsh|powershell|iex|Invoke-Expression)\b/i.test(command) ||
        /\b(?:Remove-Item|rm|rmdir|rd)\b[^\r\n]*(?:-r(?:ecurse)?\b|-rf\b|\/s\b)/i.test(command),
    )
  ) {
    return 'deny';
  }
  const exact = [...input.rules]
    .reverse()
    .find(r => r.action === input.action && JSON.stringify(r.resources) === JSON.stringify(input.resources));
  if (exact) return exact.effect;
  if (
    input.mode === 'rules' &&
    input.action === 'shell' &&
    input.resources.every(r => input.inspections.includes(r))
  ) {
    return 'allow';
  }
  return 'ask';
}
