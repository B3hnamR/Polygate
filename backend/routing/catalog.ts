import type { Model, Provider } from '../types';
import { reconcileModels, models, settings } from '../state';
import { absent, completeCatalog, reconciliation } from './reconcile';

export function codingScore(id: string) {
  let score = 50;
  if (/coder|code|deepseek|qwen|glm/i.test(id)) score += 15;
  if (/reason|thinking/i.test(id)) score += 8;
  if (/flash|mini|light/i.test(id)) score -= 4;
  const n = Number(id.match(/(\d+)b(?:\b|-)/i)?.[1]);
  return n >= 70 ? score + 10 : score;
}

type Facts = {name?: string; images?: boolean; context?: number; maxOutput?: number; reasoning?: boolean};
function describe(x: any, upstreamId: string, facts?: Facts) {
  const inputs = x.modalities?.input ?? x.architecture?.input_modalities ?? x.input_modalities;
  const images = Array.isArray(inputs)
    ? inputs.some(v => /^image(\/|$)/i.test(String(v))) : facts?.images;
  return {
    name: x.name || facts?.name || upstreamId,
    context: x.context_length || facts?.context || 0,
    output: facts?.maxOutput || x.maxOutput || 0,
    reasoning: !!(facts?.reasoning || x.reasoning),
    tools: x.tool_call !== false,
    ...(images !== undefined ? {images} : {}),
  };
}

// A provider may be disabled or edited while its catalog request is in flight.
export function catalogConfig(p: Provider) {
  return JSON.stringify([p.id,p.kind,p.baseUrl,p.apiKey,p.selected,p.models,p.routeId,p.routes]);
}

const refreshes=new WeakMap<Provider,symbol>();
export function beginCatalog(p:Provider){
  const token=Symbol();
  const config=catalogConfig(p);
  refreshes.set(p,token);
  const current=()=>refreshes.get(p)===token && settings.providers.includes(p)
    && p.enabled && catalogConfig(p)===config;
  return {config,current};
}

export async function applyCatalog(
  p: Provider, config: string, list: any[], authoritative: boolean, facts: (id:string) => Facts | undefined, isCurrent=()=>true
) {
  if(!isCurrent())return;
  const complete = completeCatalog(p.kind);
  if (!list.length && !complete) list = p.models.map(id => ({id}));
  if (!list.length && !complete) throw Error(p.kind === 'opencode'
    ? "List this OpenCode server's provider/model IDs in Model IDs"
    : 'Provider returned an empty catalog; existing models were kept');

  const incoming = new Map<string, {upstreamId:string; info:ReturnType<typeof describe>}>();
  for (const x of list) {
    const upstreamId = x?.id ?? x;
    if (typeof upstreamId !== 'string' || !upstreamId.trim()) {
      if (complete) throw Error('Provider catalog contains an invalid model ID');
      continue;
    }
    const info = describe(x, upstreamId, p.kind === 'free' ? facts(upstreamId) : undefined);
    incoming.set(p.id + '/' + upstreamId, {upstreamId, info});
  }
  if (!complete && !incoming.size) throw Error('Provider returned an empty catalog; existing models were kept');

  const previous = [...models.values()].filter(m => m.providerId === p.id);
  const versions = previous.map(m => [m.state, m.checkedAt, m.error] as const);
  const plan = await reconciliation(p, authoritative, previous, new Set(incoming.keys()));
  await reconcileModels(()=>{
    if (!isCurrent() || !settings.providers.includes(p) || !p.enabled || catalogConfig(p) !== config) return;
    const updates: Model[] = [];
    const removed: string[] = [];
    for (const [i, prior] of previous.entries()) {
      const action = plan[i];
      const current = incoming.get(prior.id);
      incoming.delete(prior.id);
      const [state, checkedAt, error] = versions[i];
      // An intervening health check or another discovery wins over stale decisions.
      if (models.get(prior.id) !== prior || prior.state !== state ||
          prior.checkedAt !== checkedAt || prior.error !== error) continue;
      if (action === 'remove') removed.push(prior.id);
      if (action === 'missing') updates.push({...prior, state:'unavailable', error:absent});
      if (current) {
        const {info} = current;
        updates.push({...prior, ...info, context:info.context || prior.context, output:prior.learnedOutput ? Math.min(prior.learnedOutput,info.output||prior.output||prior.learnedOutput) : info.output || prior.output,
          reasoning: p.kind === 'workbuddy' || p.kind === 'qwenwork' ? info.reasoning : info.reasoning || prior.reasoning,
          ...(action === 'retry' ? {state:'unchecked' as const, error:''} : {})});
      }
    }
    for (const [id, {upstreamId, info}] of incoming) {
      if (models.has(id)) continue;
      updates.push({id, upstreamId, providerId:p.id, ...info, state:'unchecked', latency:0,
        score:codingScore(id), priority:p.kind==='kilo'?150:100, failCount:0, cooldownUntil:0, checkedAt:0, error:''});
    }
    return {updates,removed};
  });
}
