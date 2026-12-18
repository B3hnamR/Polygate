import { settings, models } from '../state';
import { rankedModels } from '../providers';
import { qwenAlias } from '../providers/qwenwork/options';
import { GatewayError } from '../queue';
import { modelAllowed } from '../keys';
import { resetTime } from '../exhaustion';
import { pausedModel } from '../explain';
import { chainFor, modelFor, AUTO_STEPS } from '../chains';
import { autoOrder, pickFrom, type Needs } from '../plan';
import type { Model, ApiKey, Chain } from '../types';

const providerEnabled=(m:Model)=>settings.providers.some(p=>p.id===m.providerId&&p.enabled);
// A chain is the user's own order: its steps that are ready right now, each tried when the one before it fails. The "fallback" setting
// does not shorten it, because the user listed these on purpose.
function chainModels(chain:Chain,ranked:Model[],key:ApiKey|undefined,needs:Needs,skipped:string[]){
  if(!chain.enabled)throw new GatewayError(`The chain "${chain.name}" is switched off in Polygate.`,404,'model_not_found');
  const out:Model[]=[];
  for(const step of chain.models){
    if(AUTO_STEPS.includes(step)){for(const m of pickFrom(autoOrder(step,ranked),3,key,needs,skipped))if(!out.includes(m))out.push(m);continue;}
    const m=modelFor(step);if(m&&ranked.includes(m)&&!out.includes(m)&&(!key?.agent||m.tools===true))out.push(m);
  }
  if(out.length)return out;
  const resting=chain.models.map(modelFor).filter((m):m is Model=>!!m&&m.state!=='unavailable'&&m.cooldownUntil>Date.now());
  if(resting.length){const soon=Math.min(...resting.map(m=>m.cooldownUntil));throw new GatewayError(`Every model in the chain "${chain.name}" is resting. The first is back at ${resetTime(soon)}.`,429,'model_paused',Math.max(1,Math.ceil((soon-Date.now())/1000)));}
  throw new GatewayError(`None of the models in the chain "${chain.name}" can answer: they are unavailable, switched off, or not allowed for this API key.`,503,'models_unavailable');
}
// `needs` is what the request asks of a model; models that are listed as unable to do it are passed over for auto and for the auto steps of a chain,
// and each one passed over is added to `skipped` with its reason. A model named on purpose (a chain step, an exact model) is never swapped out.
export function chosenModels(requested:string,key:ApiKey|undefined,needs:Needs,skipped:string[]){
  const all=rankedModels();const ranked=all.filter(m=>m.state!=='unavailable'&&m.cooldownUntil<=Date.now()&&(!key?.models?.length||modelAllowed(key,m.id)));
  const chain=chainFor(requested);if(chain)return chainModels(chain,ranked,key,needs,skipped);
  if(requested==='auto'||requested==='auto:smart'||requested==='auto:fast'){
    const eligible=autoOrder(requested,ranked);
    if(!eligible.length)throw new GatewayError('No models are ready. Refresh the catalog or wait for cooldowns.',503,'models_unavailable');return pickFrom(eligible,settings.fallback?3:1,key,needs,skipped);
  }
  const exact=models.get(requested)||all.find(m=>m.upstreamId===requested)||qwenAlias(requested,all);if(!exact)throw new GatewayError('Unknown model. Use a model from /v1/models.',404,'model_not_found');
  if(!providerEnabled(exact))throw new GatewayError('Model belongs to a disabled or removed provider. Enable it in Providers.',404,'model_not_found');
  if(key&&!modelAllowed(key,exact.id))throw new GatewayError('This API key is not allowed to use that model',403,'permission_error');
  if(exact.cooldownUntil>Date.now()){const p=pausedModel(exact.id,exact.cooldownUntil,settings.cooldowns===true);throw new GatewayError(p.message,429,'model_paused',p.retryAfter);}return [exact];
}
