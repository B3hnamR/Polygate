import { nativeEnabled } from '../native-pipe';
import { rankedModels } from '../providers';
import { aliases, qwenAlias } from '../providers/qwenwork/options';
import { GatewayError } from '../queue';
import { models, settings, usagePenalties } from '../state';
import type { Model } from '../types';
import { lookupNative, type Match } from './lookup';

// Compare strings locally. Only anonymous match flags and ranking data leave the worker.
export function exactSnapshot(requested: string) {
  const enabled = settings.providers.filter(p => p.enabled);
  const providers = new Set(enabled.map(p => p.id));
  const qwen = enabled.find(p => p.kind === 'qwenwork')?.id;
  const name = qwen && ['/', ':'].includes(requested[qwen.length])
    && requested.slice(0, qwen.length).toLowerCase() === qwen.toLowerCase()
    ? requested.slice(qwen.length + 1).toLowerCase() : undefined;
  const direct = models.get(requested);
  const matches: Model[] = [];
  const rows: Match[] = [];
  const now = Date.now();
  const penalties = direct ? undefined : usagePenalties();
  for (const m of direct ? [direct] : models.values()) {
    if (!direct && !providers.has(m.providerId)) continue;
    const upstream = m.upstreamId === requested;
    const scoped = name !== undefined && qwen === m.providerId;
    const display = scoped && (m.upstreamId.toLowerCase() === name || m.name.toLowerCase() === name);
    const alias = scoped && m.upstreamId === aliases[name];
    if (!direct && !upstream && !display && !alias) continue;
    matches.push(m);
    rows.push({canonical: !!direct, upstream, display, alias, cooling: m.cooldownUntil > now,
      priority: Number.isFinite(m.priority) ? m.priority : 0,
      score: (Number.isFinite(m.score) ? m.score : 0) - (penalties?.get(m.id) || 0),
      latency: Number.isFinite(m.latency) && m.latency ? m.latency : 1e9});
  }
  return {matches, rows};
}

export async function resolveExact(requested: string,signal?:AbortSignal) {
  if (!nativeEnabled) {
    const direct = models.get(requested);
    if (direct) return direct;
    const ranked = rankedModels();
    return ranked.find(m => m.upstreamId === requested) || qwenAlias(requested, ranked);
  }
  const {matches, rows} = exactSnapshot(requested);
  if (!rows.length) return;
  const index = await lookupNative(rows,signal);
  if (index === null) return;
  const model = matches[index];
  if (models.get(model.id) !== model) {
    throw new GatewayError('The model catalog changed. Retry the request.', 503, 'models_unavailable');
  }
  return model;
}
