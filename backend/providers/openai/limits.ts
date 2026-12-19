import {inspectRefusal} from './refusal';
export {namedOutputLimit} from './refusal';
import {referenceLimit} from './policy';
import type {Model} from '../../types';
import type {GenerationAccounting} from '../../providers';
import {classifyCompatibleRefusal,compatibleLimit,learnOutput} from '../../state';
import {logEvent} from '../../logbook';

function decision(requested:number,ceiling:number,retry:boolean){
  const next=(compatibleLimit??referenceLimit)(requested,ceiling,Number(retry));
  if(next===0)return 0;
  if(!Number.isFinite(next)||next<=0||next>=requested||(retry&&next<256))
    throw Error('Invalid compatible output limit');
  return next;
}

const OUTPUT_KEYS=['max_tokens','max_completion_tokens','max_output_tokens'];
// A request asking for more output than the model allows is refused with 400. It is asked once more with the limit the refusal names
// (or 8k when it names none), and the limit that worked is kept on the model, so later requests are sent within it from the start.
export async function withOutputLimit(m:Model,body:any,send:(b:any)=>Promise<Response>,accounting?:GenerationAccounting,signal?:AbortSignal){
  const keys=OUTPUT_KEYS.filter(k=>typeof body[k]==='number'&&Number.isFinite(body[k]));
  const clamp=(value:any,limit:number)=>Object.fromEntries(keys.map(k=>[k,Math.min(value[k],limit)]));
  const initial=keys.length?decision(Math.max(...keys.map(k=>body[k])),m.output||0,false):0;
  const first=initial?{...body,...clamp(body,initial)}:body;
  const r=await send(first);
  if(r.status!==400||!keys.length)return r;
  // Inspect a copy so a terminal 400 retains all headers and the original body.
  const text=await r.clone().text();
  const {usage,ceiling}=inspectRefusal(text,classifyCompatibleRefusal);
  accounting?.failed(usage);
  if(ceiling<0)return r;
  const requested=Math.max(...keys.map(k=>first[k]));
  const next=decision(requested,ceiling,true);
  if(!next)return r;
  await r.body?.cancel().catch(()=>{});
  signal?.throwIfAborted();
  const retry=await send({...first,...clamp(first,next)});
  if(retry.ok){await learnOutput(m,next);logEvent('info','models',`${m.id} refused ${requested} output tokens; it was asked again with ${next}, and Polygate keeps that limit for it`,{model:m.id});}
  return retry;
}
