import type { Model, Provider } from '../types';
import { reconcileModels, models, settings } from '../state';
import { absent, completeCatalog, reconciliation } from './reconcile';

import {signals,type Facts} from './capabilities';
export {codingScore} from './capabilities';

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

  const incoming = new Map<string, {upstreamId:string; name:string; features:ReturnType<typeof signals>}>();
  for (const x of list) {
    const upstreamId = x?.id ?? x;
    if (typeof upstreamId !== 'string' || !upstreamId.trim()) {
      if (complete) throw Error('Provider catalog contains an invalid model ID');
      continue;
    }
    const id=p.id+'/'+upstreamId;
    const known=p.kind==='free'?facts(upstreamId):undefined;
    const name=typeof x.name==='string' && x.name || known?.name || upstreamId;
    incoming.set(id,{upstreamId,name,features:signals(id,x,known,models.get(id),p.kind)});
  }
  if (!complete && !incoming.size) throw Error('Provider returned an empty catalog; existing models were kept');

  const previous = [...models.values()].filter(m => m.providerId === p.id);
  const versions = previous.map(m => [m.state, m.checkedAt, m.error, m.output, m.images] as const);
  const ids=[...incoming.keys()];
  const {actions,capabilities}=await reconciliation(p,authoritative,previous,new Set(ids),
    [...incoming.values()].map(item=>item.features));
  const resolved=new Map(ids.map((id,i)=>[id,capabilities[i]]));
  await reconcileModels(()=>{
    if (!isCurrent() || !settings.providers.includes(p) || !p.enabled || catalogConfig(p) !== config) return;
    const updates: Model[] = [];
    const removed: string[] = [];
    for (const [i, prior] of previous.entries()) {
      const action = actions[i];
      const current = incoming.get(prior.id);
      incoming.delete(prior.id);
      const [state, checkedAt, error, output, images] = versions[i];
      // An intervening health check or another discovery wins over stale decisions.
      if (models.get(prior.id) !== prior || prior.state !== state ||
          prior.checkedAt !== checkedAt || prior.error !== error || prior.output!==output || prior.images!==images) continue;
      if (action === 'remove') removed.push(prior.id);
      if (action === 'missing') updates.push({...prior, state:'unavailable', error:absent});
      if (current) {
        const {score,priority,...info}=resolved.get(prior.id)!;
        updates.push({...prior,...info,name:current.name,
          ...(action === 'retry' ? {state:'unchecked' as const, error:''} : {})});
      }
    }
    for (const [id, {upstreamId,name}] of incoming) {
      if (models.has(id)) continue;
      updates.push({id, upstreamId, providerId:p.id,name,...resolved.get(id)!, state:'unchecked', latency:0,
        failCount:0, cooldownUntil:0, checkedAt:0, error:''});
    }
    return {updates,removed};
  });
}
