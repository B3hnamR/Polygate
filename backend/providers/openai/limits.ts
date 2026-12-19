import {referenceLimit} from './policy';
import type {Model} from '../../types';
import type {GenerationAccounting} from '../../providers';
import {compatibleLimit,learnOutput} from '../../state';
import {logEvent} from '../../logbook';

function decision(requested:number,ceiling:number,retry:boolean){
  const next=(compatibleLimit??referenceLimit)(requested,ceiling,Number(retry));
  if(next===0)return 0;
  if(!Number.isFinite(next)||next<=0||next>=requested||(retry&&next<256))
    throw Error('Invalid compatible output limit');
  return next;
}

const OUTPUT_KEYS=['max_tokens','max_completion_tokens','max_output_tokens'];
// The output limit a refusal names ("at most 16384 completion tokens", "maximum is 8192"), or 0.
export function namedOutputLimit(text:string){const m=text.match(/(?:at most|maximum(?:\s+(?:of|is|value is|allowed is))?|up to|no more than|less than or equal to|<=)\s*:?\s*(\d{3,7})/i);return m?Number(m[1]):0;}
const refusesOutput=(text:string)=>/max_(?:completion_|output_)?tokens|max.?tokens|(?:output|completion) tokens/i.test(text);
// A request asking for more output than the model allows is refused with 400. It is asked once more with the limit the refusal names
// (or 8k when it names none), and the limit that worked is kept on the model, so later requests are sent within it from the start.
export async function withOutputLimit(m:Model,body:any,send:(b:any)=>Promise<Response>,accounting?:GenerationAccounting){
  const keys=OUTPUT_KEYS.filter(k=>typeof body[k]==='number'&&Number.isFinite(body[k]));
  const clamp=(value:any,limit:number)=>Object.fromEntries(keys.map(k=>[k,Math.min(value[k],limit)]));
  const initial=keys.length?decision(Math.max(...keys.map(k=>body[k])),m.output||0,false):0;
  const first=initial?{...body,...clamp(body,initial)}:body;
  const r=await send(first);
  if(r.status!==400||!keys.length)return r;
  const text=await r.text().catch(()=>'');const again=()=>new Response(text,{status:400,headers:{'content-type':r.headers.get('content-type')||'application/json'}});
  if(accounting){let usage;try{usage=JSON.parse(text)?.usage;}catch{}accounting.failed(usage);}
  if(!refusesOutput(text))return again();
  const requested=Math.max(...keys.map(k=>first[k]));
  const next=decision(requested,namedOutputLimit(text),true);
  if(!next)return again();
  const retry=await send({...first,...clamp(first,next)});
  if(retry.ok){await learnOutput(m,next);logEvent('info','models',`${m.id} refused ${requested} output tokens; it was asked again with ${next}, and Polygate keeps that limit for it`,{model:m.id});}
  return retry;
}
