import type {Provider,BuddyAccount} from './types';
import type {GenerationAccounting} from './providers';
import {GatewayError} from './queue';
import {routeForProvider} from './transport';
import {active,authorize,balance,completion,config,eligible,pool,region} from './workbuddy-accounts';
import {persist} from './state';

const text=(v:unknown)=>typeof v==='string'?v.trim().slice(0,200):'';
const count=(v:unknown)=>typeof v==='number'&&Number.isSafeInteger(v)&&v>0?v:0;
export function parseWorkbuddyCatalog(doc:any){
  if(!Array.isArray(doc?.data)||!doc.data.length)throw new GatewayError('WorkBuddy returned no models. Check your account status and model access.',502);
  const seen=new Set<string>();
  const chat=(doc.data as any[]).filter(row=>!row?.image_generation&&!row?.video_generation&&
    (!Array.isArray(row?.modalities?.output)||row.modalities.output.includes('text')));
  if(!chat.length)throw new GatewayError('WorkBuddy did not list any chat models.',502);
  return chat.map(row=>{
    const id=text(row?.id);
    if(!id||id!==row.id||id.length>=200||/[\s\x00-\x1f]/.test(id)||seen.has(id))
      throw new GatewayError('WorkBuddy returned an invalid or duplicate model ID.',502);
    seen.add(id);
    return {id,name:text(row.name)||id,region:id.startsWith('global:')?'Global':id.startsWith('cn:')?'CN':'Default',
      context_length:count(row.context_length),maxOutput:count(row.max_output_tokens),
      reasoning:row.supports_reasoning===true||row.reasoning===true,
      tool_call:row.supports_tool_call===true||row.tool_call===true,
      ...(row.supports_images===true||(Array.isArray(row.modalities?.input)&&row.modalities.input.includes('image'))?{modalities:{input:['text','image']}}:{}),
      paidVariantOf:text(row.paid_variant_of),credits:text(row.credits),promo:text(row.promo_label),promoCredits:text(row.promo_credits??row.promoCredits),
      tier:text(row.tier),vendor:text(row.vendor)};
  });
}

async function catalogFor(a:BuddyAccount,route:string){
  const data=await config(a,route);
  if(!Array.isArray(data.models))throw new GatewayError('WorkBuddy returned no catalog.',502);
  const rows=data.models.filter((m:any)=>m&&!m.disabled&&typeof m.id==='string'&&m.id.trim()&&
    !m.imageGeneration&&!m.videoGeneration&&!m.tags?.some?.((t:string)=>/^(image_generation|video_generation|embedding)$/i.test(t)));
  const catalog=parseWorkbuddyCatalog({data:rows.map((m:any)=>({...m,id:region(a)+':'+m.id.trim(),
    context_length:m.maxInputTokens||m.contextWindow?.defaultLength,max_output_tokens:m.maxOutputTokens,
    supports_reasoning:m.supportsReasoning||m.onlyReasoning,supports_tool_call:m.supportsToolCall,supports_images:m.supportsImages,
    paid_variant_of:m.paidVariantOf||m.paid_variant_of}))});
  if(!pool().accounts.includes(a)||!eligible(a))return [];
  a.models=catalog.map(m=>m.id);
  a.freeModels=catalog.filter(m=>m.credits==='x0.00'||m.promoCredits==='x0.00').map(m=>m.id);
  return catalog;
}
export async function workbuddyCatalog(_p:Provider,route:string){
  const accounts=pool().accounts.filter(eligible);
  if(!accounts.length)throw new GatewayError('Add or resume a WorkBuddy account to load models.',400);
  const results=await Promise.allSettled(accounts.map(a=>catalogFor(a,route)));
  const rows=results.flatMap(r=>r.status==='fulfilled'?r.value:[]);
  const failed=results.find(r=>r.status==='rejected');
  // A partial response must not retire another region's saved models.
  if(failed&&accounts.some((a,i)=>results[i].status==='rejected'&&a.models?.some(id=>!rows.some(m=>m.id===id))))
    throw failed.reason;
  if(!rows.length)throw failed?.reason||new GatewayError('No available WorkBuddy models.',502);
  persist();
  return [...new Map(rows.map(m=>[m.id,m])).values()];
}
export async function inspectWorkbuddy(p:Provider){
  const catalog=await workbuddyCatalog(p,routeForProvider(p,'',true).id);
  const all=pool().accounts,ready=all.filter(eligible);
  return {catalog,health:{healthy:ready.length,total:all.length,lowCredit:ready.filter(a=>a.credits!==null&&a.credits>0&&a.credits<10).length,
    zeroCredit:ready.filter(a=>a.credits===0).length,reauth:all.filter(a=>a.disabled).length,
    cn:catalog.some(m=>m.region==='CN'),global:catalog.some(m=>m.region==='Global')}};
}
const candidates=(id:string)=>pool().accounts.filter(a=>eligible(a)&&(a.credits!==0||a.freeModels?.includes(id))&&id.startsWith(region(a)+':')&&a.models?.includes(id));
export function workbuddyCapacity(p:Provider,id:string){
  routeForProvider(p,id,true);
  return {available:candidates(id).length,total:pool().accounts.length};
}
const cursors=new Map<string,number>();
function choose(id:string,excluded?:Set<BuddyAccount>){
  const list=candidates(id).filter(a=>!excluded?.has(a));
  if(!list.length){
    if(excluded?.size)return null;
    throw new GatewayError('No active WorkBuddy account offers this model. Refresh the catalog.',503,'provider_unavailable');
  }
  if(pool().strategy==='sequential')return list[0];
  if(pool().strategy==='round_robin'){
    const index=(cursors.get(id)||0)%list.length;cursors.set(id,index+1);return list[index];
  }
  if(pool().strategy==='lru')
    return [...list].sort((a,b)=>(a.lastUsed||0)-(b.lastUsed||0)||(active.get(a)||0)-(active.get(b)||0))[0];
  const weights=list.map(a=>Math.sqrt(Math.max(1,a.credits??1))/(1+(active.get(a)||0)));
  let draw=Math.random()*weights.reduce((a,b)=>a+b,0);
  return list.find((_,i)=>(draw-=weights[i])<=0)||list[0];
}
export async function workbuddyChat(id:string,body:any,signal:AbortSignal,route:string,accounting?:GenerationAccounting,maxOutput?:number){
  const tried=new Set<BuddyAccount>();
  while(true){
    const picked=choose(id,tried);
    if(!picked)throw new GatewayError('No active WorkBuddy account offers this model. Refresh the catalog.',503,'provider_unavailable');
    const a:BuddyAccount=picked;
    a.lastUsed=Date.now();
    tried.add(a);
    let retriedAuth=false;
    while(true){
      active.set(a,(active.get(a)||0)+1);
      let released=false;
      function release(skipBalance=false){
        if(released)return;
        released=true;active.set(a,Math.max(0,(active.get(a)||1)-1));
        if(!skipBalance&&pool().accounts.includes(a)&&eligible(a)&&Date.now()-(a.checked||0)>300000){
          a.checked=Date.now();void balance(a,route).catch(()=>{});
        }
      }
      let counted=false;
      try{
        await authorize(a,route);
        if(!candidates(id).includes(a))throw new GatewayError('WorkBuddy account changed.',503);
        const payload={...body,model:id.slice(id.indexOf(':')+1),stream:true};
        if(payload.max_completion_tokens!=null){payload.max_tokens=payload.max_completion_tokens;delete payload.max_completion_tokens;}
        if(maxOutput&&maxOutput>0&&typeof payload.max_tokens==='number'&&payload.max_tokens>maxOutput)payload.max_tokens=maxOutput;
        counted=true;
        accounting?.before(payload,undefined,undefined,a.uid);
        const r=await completion(a,route,payload,signal);
        if(!r.ok||!r.body){
          accounting?.failed();
          if(r.status===401){
            a.expires=0;
            if(!retriedAuth&&a.refresh){
              retriedAuth=true;release(true);
              await r.body?.cancel().catch(()=>{});
              try{await authorize(a,route);continue;}catch{/* authorize disables only confirmed invalid credentials. */}
            }else{
              a.disabled=true;persist();
            }
          }
          release(true);
          const hasNext=candidates(id).some(other=>!tried.has(other));
          if(hasNext&&!signal.aborted&&(r.status===401||r.status===402||r.status===429||r.status>=500)){
            await r.body?.cancel().catch(()=>{});
            break;
          }
          return r;
        }
        const reader=r.body.getReader();
        return new Response(new ReadableStream({
          async pull(controller){
            try{const item=await reader.read();if(item.done){release();controller.close();}else controller.enqueue(item.value);}
            catch(e){release();controller.error(e);}
          },
          cancel(reason){release();return reader.cancel(reason);}
        }),{status:r.status,headers:r.headers});
      }catch(e){
        if(counted)accounting?.failed();
        release(true);
        if(!signal.aborted&&candidates(id).some(other=>!tried.has(other)))break;
        throw e;
      }
    }
  }
}
