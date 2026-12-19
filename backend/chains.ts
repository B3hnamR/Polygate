import { edgePolicy, settings, models } from './state';
import { AUTO_CHAIN_STEPS, MAX_CHAIN_STEPS, validateChainPolicy } from './edge-policy';
import { GatewayError } from './queue';
import type { Chain } from './types';

// A chain's steps are real model ids or these aliases (an alias stands for its best few models at that point in the order).
export const AUTO_STEPS = AUTO_CHAIN_STEPS;
export const MAX_CHAINS = 30;
export const MAX_STEPS = MAX_CHAIN_STEPS;
const NAME = /^[a-z0-9][a-z0-9._-]{0,39}$/;
export const chainFor = (name: string) => settings.chains?.find(c => c.name === name);
export const modelFor = (id: string) => {
  const direct = models.get(id); if (direct) return direct;
  const enabled = new Set(settings.providers.filter(p => p.enabled).map(p => p.id));
  const list = [...models.values()].filter(m => m.upstreamId === id);
  return list.find(m => enabled.has(m.providerId) && m.state !== 'unavailable') || list.find(m => enabled.has(m.providerId)) || list[0];
};

// Checks a chain from the dashboard or the API before anything is saved. `existing` is the saved version being edited: steps it
// already holds stay valid even when their model has since left the provider's catalog, so an old chain can still be reordered.
export function cleanChain(raw: any, existing?: Chain): Chain {
  const name = String(raw?.name ?? '').trim().toLowerCase();
  const rawSteps = Array.isArray(raw?.models) ? raw.models.map((entry: any) => String(entry ?? '').trim()) : [];
  const res = validateChainPolicy(
    {
      name,
      collidesModel: Boolean(modelFor(name)),
      collidesChain: Boolean(settings.chains?.some(c => c.name === name && c.id !== existing?.id)),
      steps: rawSteps,
      knownMask: rawSteps.map((step: string) => Boolean(modelFor(step) || existing?.models.includes(step))),
      description: String(raw?.description ?? '').trim(),
      enabledValid: raw?.enabled === undefined || typeof raw.enabled === 'boolean',
    },
    edgePolicy,
  );
  if (!res.ok) {
    const messages = {
      invalid_name: 'Give the chain a short name of letters, numbers, dots, dashes or underscores, such as my-coding.',
      reserved_auto: '"auto" is already built in. Pick another name.',
      collides_model: `A model is already called "${name}". Pick another name.`,
      collides_chain: `A chain called "${name}" already exists.`,
      empty_steps: 'Add at least one model to the chain.',
      too_many_steps: `A chain can have up to ${MAX_STEPS} steps.`,
      unknown_step: `"${(res.step || '').slice(0, 80)}" is not a model Polygate knows. Pick one from the Models page.`,
      duplicate_step: `"${res.step || ''}" is in the chain twice.`,
      invalid_enabled: 'Expected a boolean',
    };
    throw new GatewayError(messages[res.code], 400, 'invalid_chain');
  }
  return {
    id: existing?.id || crypto.randomUUID(),
    name: res.name,
    description: res.description || undefined,
    enabled: raw.enabled ?? existing?.enabled ?? true,
    models: res.steps,
    created: existing?.created || Date.now(),
  };
}