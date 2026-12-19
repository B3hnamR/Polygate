import {agentPolicy,models,settings} from './state';
import {AUTO_STEPS,modelFor} from './chains';
import {modelAllowed} from './keys';
import {autoOrder} from './plan';
import {chainSummaryPolicy} from './agent-policy';

// Catalog metadata only. Actual choice/failover remains in the gateway and never changes a session's chain pin.
export function agentChains(){
  const key=settings.keys.find(k=>k.agent);
  const candidates=[...models.values()].filter(m=>m.tools&&m.state!=='unavailable'&&settings.providers.some(p=>p.id===m.providerId&&p.enabled)&&(!key||modelAllowed(key,m.id)));
  return (settings.chains||[]).filter(c=>c.enabled).map(c=>{
    const members=[...new Set(c.models.flatMap(step=>AUTO_STEPS.includes(step)?autoOrder(step,candidates):[modelFor(step)].filter((m):m is NonNullable<typeof m>=>!!m&&candidates.includes(m))))];
    return chainSummaryPolicy({
      name:c.name,
      description:c.description||'',
      stepNames:c.models,
      members:members.map(m=>({
        context:m.context,
        output:m.output,
        is_free:settings.providers.find(p=>p.id===m.providerId)?.kind==='free',
      })),
    },agentPolicy);
  });
}
