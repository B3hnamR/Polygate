import { referenceRetry } from './retry';
import { AUTO_STEPS, modelFor } from '../chains';
import { logEvent } from '../logbook';
import { modelAllowed } from '../keys';
import { lacks, type Needs } from '../plan';
import { GatewayError } from '../queue';
import { models, settings, usagePenalties } from '../state';
import { routeForProvider } from '../transport';
import type { ApiKey, Chain, Model, Provider } from '../types';
import { candidate, selectNative, type Step } from './native';

function routed(provider: Provider, m: Model) {
  try {
    routeForProvider(provider, m.id, true);
    return true;
  } catch {
    return false;
  }
}

export function routingSnapshot(
  requested: string, key: ApiKey | undefined, needs: Needs, chain?: Chain
) {
  const now = Date.now();
  const providers = new Map(settings.providers.filter(p => p.enabled).map(p => [p.id, p]));
  const eligible = [...models.values()].filter(m => providers.has(m.providerId)
    && m.state !== 'unavailable' && m.cooldownUntil <= now && (!key || modelAllowed(key, m.id)));
  const steps: Step[] = [];
  for (const name of chain?.models ?? [requested]) {
    if (AUTO_STEPS.includes(name)) steps.push(name as Step);
    else {
      const match = modelFor(name);
      const index = match ? eligible.indexOf(match) : -1;
      if (index >= 0) steps.push(index);
    }
  }
  const automatic = steps.some(s => typeof s === 'string');
  const penalties = automatic ? usagePenalties() : undefined;
  const rows = eligible.map(m => candidate(m, penalties?.get(m.id) ?? 0,
    !automatic || routed(providers.get(m.providerId)!, m)));
  const input = {
    steps, agent: !!key?.agent, chain: !!chain, fallback: !!settings.fallback, needs,
  };
  return {input, rows, eligible};
}

export async function resolveSnapshot(
  requested: string, key: ApiKey | undefined, needs: Needs, chain?: Chain, signal?:AbortSignal
) {
  const {input, rows, eligible} = routingSnapshot(requested, key, needs, chain);
  if (!input.steps.length || !rows.length) return { picks: [], reports: [], eligible, retry: referenceRetry(false, 0) };
  const plan = await selectNative(input, rows, signal);
  const picks = plan.picks.map(i => eligible[i]);
  if (picks.some(m => models.get(m.id) !== m)) {
    throw new GatewayError('The model catalog changed. Retry the request.', 503, 'models_unavailable');
  }
  return {picks, reports: plan.reports, eligible, retry:plan.retry};
}

export async function planSnapshot(
  requested: string, key: ApiKey | undefined, needs: Needs, skipped: string[], chain?: Chain, signal?:AbortSignal
) {
  const {picks, reports, eligible, retry} = await resolveSnapshot(requested, key, needs, chain, signal);
  for (const report of reports) {
    const reasons = report.skipped.map(i => {
      const m = eligible[i];
      const reason = lacks(m, needs)?.short ?? 'route unavailable';
      return report.relaxed ? `${m.id}: ${reason}` : `${m.id} (${reason})`;
    });
    if (report.relaxed) {
      logEvent('warn', 'requests', `No model is listed as able to handle this request (${reasons.join(', ')}); trying the best ones anyway`);
    } else {
      skipped.push(...reasons);
      if (report.extra) skipped.push('+' + report.extra + ' more');
    }
  }
  return {picks, retry};
}
