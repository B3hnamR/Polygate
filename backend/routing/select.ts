import { referenceRetry } from './retry';
import { settings } from '../state';
import { rankedModels } from '../providers';
import { resolveExact } from './exact';
import { GatewayError } from '../queue';
import { modelAllowed } from '../keys';
import { resetTime } from '../exhaustion';
import { pausedModel } from '../explain';
import { chainFor, modelFor, AUTO_STEPS } from '../chains';
import { autoOrder, pickFrom, type Needs } from '../plan';
import type { Model, ApiKey, Chain } from '../types';
import { nativeEnabled } from '../native-pipe';
import { planSnapshot } from './snapshot';

function emptyChain(chain: Chain): never {
  const resting = chain.models.map(modelFor).filter((m): m is Model =>
    !!m && m.state !== 'unavailable' && m.cooldownUntil > Date.now());
  if (resting.length) {
    const soon = Math.min(...resting.map(m => m.cooldownUntil));
    throw new GatewayError(`Every model in the chain "${chain.name}" is resting. The first is back at ${resetTime(soon)}.`,
      429, 'model_paused', Math.max(1, Math.ceil((soon - Date.now()) / 1000)));
  }
  throw new GatewayError(`None of the models in the chain "${chain.name}" can answer: they are unavailable, switched off, or not allowed for this API key.`,
    503, 'models_unavailable');
}

// Standalone compatibility reference. Named steps preserve user order.
function reference(requested: string, key: ApiKey | undefined, needs: Needs, skipped: string[], chain?: Chain) {
  const ranked = rankedModels().filter(m => m.state !== 'unavailable'
    && m.cooldownUntil <= Date.now() && (!key || modelAllowed(key, m.id)));
  const out: Model[] = [];
  for (const step of chain?.models ?? [requested]) {
    if (AUTO_STEPS.includes(step)) {
      const limit = chain || settings.fallback ? 3 : 1;
      for (const m of pickFrom(autoOrder(step, ranked), limit, key, needs, skipped)) {
        if (!out.includes(m)) out.push(m);
      }
    } else {
      const m = modelFor(step);
      if (m && ranked.includes(m) && !out.includes(m) && (!key?.agent || m.tools === true)) out.push(m);
    }
  }
  return out;
}

async function exactModel(requested: string, key?: ApiKey, signal?:AbortSignal) {
  const exact = await resolveExact(requested,signal);
  if (!exact) throw new GatewayError('Unknown model. Use a model from /v1/models.', 404, 'model_not_found');
  const provider = exact.providerId;
  if (!settings.providers.some(p => p.id === provider && p.enabled)) {
    throw new GatewayError('Model belongs to a disabled or removed provider. Enable it in Providers.', 404, 'model_not_found');
  }
  if (key && !modelAllowed(key, exact.id)) {
    throw new GatewayError('This API key is not allowed to use that model', 403, 'permission_error');
  }
  if (exact.cooldownUntil > Date.now()) {
    const p = pausedModel(exact.id, exact.cooldownUntil, settings.cooldowns === true);
    throw new GatewayError(p.message, 429, 'model_paused', p.retryAfter);
  }
  return {picks:[exact], retry:referenceRetry(false, 1)};
}

function referencePlan(requested: string, key: ApiKey | undefined, needs: Needs, skipped: string[], chain?: Chain) {
  const picks = reference(requested, key, needs, skipped, chain);
  return {picks, retry:referenceRetry(!!chain, picks.length)};
}

export async function chosenModels(requested: string, key: ApiKey | undefined, needs: Needs, skipped: string[], signal?:AbortSignal) {
  signal?.throwIfAborted();
  const chain = chainFor(requested);
  if (chain && !chain.enabled) {
    throw new GatewayError(`The chain "${chain.name}" is switched off in Polygate.`, 404, 'model_not_found');
  }
  if (!chain && !AUTO_STEPS.includes(requested)) return exactModel(requested, key,signal);
  const plan = nativeEnabled
    ? await planSnapshot(requested, key, needs, skipped, chain,signal)
    : referencePlan(requested, key, needs, skipped, chain);
  if (plan.picks.length) return plan;
  if (chain) emptyChain(chain);
  throw new GatewayError('No models are ready. Refresh the catalog or wait for cooldowns.', 503, 'models_unavailable');
}
