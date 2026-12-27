import {schedule} from '../schedule';
import {providerRequest} from '../payload';
import type {Provider,BuddyAccount} from '../../types';
import type {GenerationAccounting} from '../../providers';
import {GatewayError} from '../../queue';
import {routeForProvider} from '../../transport';
import {active,authorize,balance,completion,config,eligible,pool,region} from './accounts';
import {computeWorkbuddyHealth,decideWorkbuddyFailure} from './policy';
import {persist,providerCatalog,providerPayload,providerSchedule,workbuddyPolicy} from '../../state';

import {workbuddyModels} from './catalog';
export {parseWorkbuddyCatalog} from './catalog';

async function catalogFor(a:BuddyAccount,route:string){
  const data=await config(a,route);
  if(!Array.isArray(data.models))throw new GatewayError('WorkBuddy returned no catalog.',502);
  const catalog=workbuddyModels(data.models,region(a),providerCatalog);
  if(!pool().accounts.includes(a)||!eligible(a))return [];
  a.models=catalog.map(m=>m.id);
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
export async function inspectWorkbuddy(p:Provider): Promise<import('../../../shared/contracts/workbuddy').WorkbuddyReport>{
  const catalog=await workbuddyCatalog(p,routeForProvider(p,'',true).id);
  const all=pool().accounts;
  return {catalog,health:computeWorkbuddyHealth(
    all.map(a=>({paused:Boolean(a.paused),disabled:Boolean(a.disabled),credits:a.credits})),
    catalog.some(m=>m.region==='CN'),
    catalog.some(m=>m.region==='Global'),
    workbuddyPolicy,
  )};
}
const candidates=(id:string)=>pool().accounts.filter(a=>eligible(a)&&a.credits!==0&&id.startsWith(region(a)+':')&&a.models?.includes(id));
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
  const strategy=pool().strategy;
  const mode=strategy==='sequential'||strategy==='round_robin'?strategy:'weighted';
  const [index]=schedule({kind:'workbuddy',mode,cursor:cursors.get(id)||0,
    random:mode==='weighted'?Math.random():0,rows:list.map(a=>[a.credits,active.get(a)||0])},providerSchedule);
  if(mode==='round_robin')cursors.set(id,index+1);
  return list[index];
}
export async function workbuddyChat(id:string,body:any,signal:AbortSignal,route:string,accounting?:GenerationAccounting,maxOutput?:number){
  const tried=new Set<BuddyAccount>();
  while(true){
    const picked=choose(id,tried);
    if(!picked)throw new GatewayError('No active WorkBuddy account offers this model. Refresh the catalog.',503,'provider_unavailable');
    const a:BuddyAccount=picked;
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
        const payload=providerRequest({kind:'workbuddy',model:id,chat:body,maxOutput},providerPayload);
        counted=true;
        await accounting?.before(payload,undefined,undefined,a.uid);
        const r=await completion(a,route,payload,signal);
        if(!r.ok||!r.body){
          accounting?.failed();
          const hasNext=candidates(id).some(other=>!tried.has(other));
          const decision=decideWorkbuddyFailure({
            status:r.status,
            hasRefresh:Boolean(a.refresh),
            retriedAuth,
            hasNext,
            aborted:signal.aborted,
          },workbuddyPolicy);
          if(decision.clearExpiry)a.expires=0;
          if(decision.refreshAuth){
            retriedAuth=true;release(true);
            await r.body?.cancel().catch(()=>{});
            try{await authorize(a,route);continue;}catch{/* authorize disables only confirmed invalid credentials. */}
          }else if(decision.disableAccount){
            a.disabled=true;persist();
          }
          release(true);
          if(decision.rotate){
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
