import { transform, type ProviderBridge } from './providers/native-transform';
import type { CheckItem } from './checklist';

export type AgentRecoveryPolicyInput = {
  desktop: boolean;
  engine_state: string;
  engine_installed: boolean;
  engine_message: string;
  agent_key_problem: string;
  paused_sessions: { id: string; detail: string }[];
};

export type ChecklistPolicyInput = {
  provider_count: number;
  known_count: number;
  usable_count: number;
  starting: boolean;
  first_back_label: string;
  usable_key_count: number;
  key_count: number;
  all_key_reasons: string;
  key_issues: { id: string; name: string; reason: string }[];
  any_allowed_model: boolean;
  any_routed: boolean;
  route_reason: string;
  missing_routes: { provider_id: string; provider_name: string }[];
  catalog_issues: { provider_id: string; provider_name: string; error: string }[];
  route_issues: {
    id: string;
    name: string;
    warp_down: boolean;
    rest_until_label: string | null;
    reset_until_label: string | null;
  }[];
  agent_recovery: AgentRecoveryPolicyInput;
};

const REFRESH = { label: 'Refresh catalog', endpoint: '/admin/discover' };
const PAGES = new Set(['Providers', 'Models', 'Settings', 'Routing', 'WARP', 'Agent']);

function isPlainObject(v: unknown): v is Record<string, any> {
  return !!v && typeof v === 'object' && !Array.isArray(v);
}

function callChecklist(request: object, bridge?: ProviderBridge) {
  if (!bridge) return null;
  const invalid = () => Error('Invalid native checklist policy result.');
  return { result: transform(request, bridge, invalid), invalid };
}

function validateItems(value: unknown, invalid: () => Error): CheckItem[] {
  if (!Array.isArray(value)) throw invalid();
  for (const item of value) {
    if (
      !isPlainObject(item) ||
      typeof item.id !== 'string' ||
      (item.severity !== 'blocking' && item.severity !== 'warning') ||
      typeof item.title !== 'string' ||
      typeof item.detail !== 'string' ||
      !PAGES.has(item.page)
    ) {
      throw invalid();
    }
    if (
      item.fix !== undefined &&
      (!isPlainObject(item.fix) ||
        typeof item.fix.label !== 'string' ||
        typeof item.fix.endpoint !== 'string')
    ) {
      throw invalid();
    }
  }
  return value as CheckItem[];
}

function pushAgentRecovery(items: CheckItem[], input: AgentRecoveryPolicyInput) {
  if (
    !input.desktop ||
    (!input.engine_installed && !['running', 'failed'].includes(input.engine_state))
  ) {
    return;
  }
  if (input.engine_state === 'failed') {
    items.push({
      id: 'agent_engine',
      severity: 'warning',
      title: 'The coding agent engine stopped with a problem',
      detail:
        input.engine_message ||
        'Agent sessions cannot run. Other model clients can still use the gateway.',
      page: 'Agent',
      ...(input.engine_installed
        ? { fix: { label: 'Start agent engine', endpoint: '/admin/agent/engine/start' } }
        : {}),
    });
  }
  if (input.agent_key_problem) {
    items.push({
      id: 'agent_key',
      severity: 'warning',
      title: 'The agent client key cannot be used',
      detail: `The agent key cannot make requests because ${input.agent_key_problem}. Review it in Settings; it is never enabled automatically.`,
      page: 'Settings',
    });
  }
  for (const session of input.paused_sessions) {
    items.push({
      id: `agent_paused:${session.id}`,
      severity: 'warning',
      title: 'An agent session is paused',
      detail: session.detail,
      page: 'Agent',
    });
  }
}

export function agentRecoveryItemsPolicy(
  input: AgentRecoveryPolicyInput,
  bridge?: ProviderBridge,
): CheckItem[] {
  const native = callChecklist({ op: 'agent_recovery', input }, bridge);
  if (native) {
    if (!isPlainObject(native.result)) throw native.invalid();
    return validateItems(native.result.items, native.invalid);
  }
  const items: CheckItem[] = [];
  pushAgentRecovery(items, input);
  return items;
}

export function evaluateChecklistPolicy(
  input: ChecklistPolicyInput,
  bridge?: ProviderBridge,
): CheckItem[] {
  const native = callChecklist({ op: 'evaluate', ...input }, bridge);
  if (native) {
    if (!isPlainObject(native.result)) throw native.invalid();
    return validateItems(native.result.items, native.invalid);
  }
  const items: CheckItem[] = [];
  if (!input.provider_count) {
    items.push({
      id: 'no_provider',
      severity: 'blocking',
      title: 'No provider is switched on',
      detail: 'No provider is switched on.',
      page: 'Providers',
    });
  } else if (!input.known_count && !input.starting) {
    items.push({
      id: 'no_models',
      severity: 'blocking',
      title: 'No models were found',
      detail: 'No usable models are known yet. Refresh the model catalog.',
      page: 'Models',
      fix: REFRESH,
    });
  } else if (input.known_count && !input.usable_count) {
    items.push({
      id: 'models_resting',
      severity: 'blocking',
      title: 'Every model is resting',
      detail: `All ${input.known_count} known model${input.known_count === 1 ? ' is' : 's are'} resting after errors; the first is back at ${input.first_back_label}. The pause can be turned off on the Models page.`,
      page: 'Models',
    });
  }
  if (!input.usable_key_count) {
    items.push({
      id: 'no_key',
      severity: 'blocking',
      title: 'No client key can be used',
      detail: input.key_count
        ? `No client API key can be used: ${input.all_key_reasons}.`
        : 'No client API key exists. Add one in Settings.',
      page: 'Settings',
    });
  } else {
    for (const issue of input.key_issues) {
      items.push({
        id: `key:${issue.id}`,
        severity: 'warning',
        title: `Client key "${issue.name}" ${issue.reason}`,
        detail: 'Requests that use this key are rejected.',
        page: 'Settings',
      });
    }
  }
  if (input.usable_count) {
    if (input.usable_key_count && !input.any_allowed_model) {
      items.push({
        id: 'no_allowed_model',
        severity: 'blocking',
        title: 'No client key can use the available models',
        detail:
          'No usable client API key allows a model that can be used right now. Review the key model allow-lists in Settings; the Agent key also needs a model with tool support.',
        page: 'Settings',
      });
    } else if (!input.any_routed) {
      items.push({
        id: 'no_route',
        severity: 'blocking',
        title: 'No route can take requests',
        detail: input.route_reason || 'No route can take a request right now.',
        page: 'Routing',
      });
    }
  }
  for (const m of input.missing_routes) {
    items.push({
      id: `missing:${m.provider_id}`,
      severity: 'warning',
      title: `${m.provider_name} lists a route that no longer exists`,
      detail: 'Choose its routes again on the Providers page.',
      page: 'Providers',
    });
  }
  for (const c of input.catalog_issues) {
    items.push({
      id: `catalog:${c.provider_id}`,
      severity: 'warning',
      title: `${c.provider_name}: the model list could not be read`,
      detail: c.error,
      page: 'Models',
      fix: REFRESH,
    });
  }
  let warpSaid = false;
  for (const r of input.route_issues) {
    if (r.warp_down && !warpSaid) {
      warpSaid = true;
      items.push({
        id: 'warp_down',
        severity: 'warning',
        title: 'Cloudflare WARP is not connected',
        detail: 'Requests assigned to WARP cannot leave.',
        page: 'WARP',
        fix: { label: 'Reconnect WARP', endpoint: '/admin/warp/connect' },
      });
    }
    if (r.rest_until_label !== null) {
      items.push({
        id: `rest:${r.id}`,
        severity: 'warning',
        title: `${r.name} is resting after errors`,
        detail: `Requests wait for it until ${r.rest_until_label}. If the connection is back, try it again now.`,
        page: 'Routing',
        fix: {
          label: 'Try it again now',
          endpoint: '/admin/routes/resume',
          body: { id: r.id },
        },
      });
    }
    if (r.reset_until_label !== null) {
      items.push({
        id: `used:${r.id}`,
        severity: 'warning',
        title: `${r.name} has used up its daily allowance`,
        detail: `OpenCode Free is not available through this exit until ${r.reset_until_label}.`,
        page: 'Routing',
      });
    }
  }
  pushAgentRecovery(items, input.agent_recovery);
  return items.sort((a, b) => (a.severity === b.severity ? 0 : a.severity === 'blocking' ? -1 : 1));
}
