import {pooledChat} from '../native-transport';
import {schedule} from '../schedule';
import {providerRequest} from '../payload';
export {qwenMessages} from './messages';
import {createHash,randomUUID} from 'node:crypto';
import type {Provider,QwenAccount} from '../../types';
import type {GenerationAccounting} from '../../providers';
import {GatewayError} from '../../queue';
import {routeForProvider} from '../../transport';
import {accountKey,fallbackModels,options,problem} from './options';
import {computeQwenHealth,decideQwenFailure} from './policy';
import {persist,providerCatalog,providerPayload,providerSchedule,qwenPolicy} from '../../state';
import {toOpenAI} from '../zai/provider';
import {accountRead,qPool,qSession,usable} from './auth';
export {qwenAccounts} from './auth';

import {parseQwenModels} from './catalog';
export const qwenModels=(data:any)=>parseQwenModels(data,providerCatalog);

export async function qwenCatalog(route:string){
  const accounts=qPool().accounts.filter(a=>!a.disabled&&!a.paused);
  if(!accounts.length)throw new GatewayError('Add or resume a QwenWork account first.',400);
  const results=await Promise.allSettled(accounts.map(async a=>{
    try{return qwenModels(await accountRead(a,route,'/api/desktop/chat-modes',{},'chatModes'));}
    catch(e){
      const code=e instanceof GatewayError?e.status:502;
      problem(a,'Catalog',code);
      if(!options().fallback||code<500||a.disabled||e instanceof GatewayError&&e.type==='route_unavailable')throw e;
      const cached=a.catalog?.length?a.catalog:null;
      return (cached||qwenModels({catalog:fallbackModels})).map(m=>({...m,source:cached?'Cached':'Fallback'}));
    }
  }));
  const models=new Map<string,any>();
  results.forEach((result,i)=>{
    const a=accounts[i];
    if(result.status==='rejected'||!qPool().accounts.includes(a)||a.paused||a.disabled)return;
    for(const m of result.value)if(!m.source||!models.has(m.id))models.set(m.id,m);
  });
  const failure=results.find(r=>r.status==='rejected');
  if(failure&&(!models.size||accounts.some((a,i)=>results[i].status==='rejected'&&Object.keys(a.formats||{}).some(id=>!models.has(id)))))throw failure.reason;
  if(!models.size)throw new GatewayError('No QwenWork accounts available.',503);
  results.forEach((r,i)=>{
    if(r.status==='fulfilled'){
      if(!r.value[0]?.source)accounts[i].catalog=r.value;
      accounts[i].formats=Object.fromEntries(r.value.map(m=>[m.id,m.format]));
    }
  });
  persist();return [...models.values()];
}
export async function qwenInspect(p:Provider){
  const catalog=await qwenCatalog(routeForProvider(p,'',true).id);
  const all=qPool().accounts;
  return {catalog,health:computeQwenHealth(
    all.map(a=>({usable:usable(a),disabled:Boolean(a.disabled),credits:a.credits})),
    qwenPolicy,
  )};
}
const candidates=(id:string)=>qPool().accounts.filter(a=>usable(a)&&Object.hasOwn(a.formats||{},id));
export function qwenCapacity(p:Provider,id:string){
  if(typeof id!=='string')throw new GatewayError('Select a QwenWork model.',400);
  routeForProvider(p,id,true);
  return {available:candidates(id).length,total:qPool().accounts.length};
}

const OPENAI_USER_AGENT='opencode/0.47.0-26112401 ai-sdk/provider-utils/4.0.23 runtime/node.js/22';
const ANTHROPIC_USER_AGENT='opencode/0.47.0-26112401 ai-sdk/provider-utils/4.0.27 runtime/node.js/22';
const ANTHROPIC_VERSION='2023-06-01';
const ANTHROPIC_BETA='interleaved-thinking-2025-05-14,fine-grained-tool-streaming-2025-05-14';

export function qwenApiHeaders(access:string,sessionId:string,messages:boolean,affinity?:string):Record<string,string>{
  const sessionAffinity=affinity||'ses_'+createHash('sha256').update(sessionId).digest('hex').slice(0,24);
  return {
    authorization:'Bearer '+access,
    'content-type':'application/json',
    accept:'*/*',
    'accept-language':'*',
    'sec-fetch-mode':'cors',
    'user-agent':messages?ANTHROPIC_USER_AGENT:OPENAI_USER_AGENT,
    'x-mm-client-request-source':'qwenwork_desktop',
    'x-mm-device-type':'windows',
    'x-qwenwork-app-mode':'standard',
    'x-session-id':sessionId,
    'x-session-affinity':sessionAffinity,
    'x-mm-client-request-id':randomUUID(),
    'x-mm-client-trace-id':randomUUID().replace(/-/g,''),
    ...(messages?{'x-api-key':access,'anthropic-version':ANTHROPIC_VERSION,'anthropic-beta':ANTHROPIC_BETA}:{}),
  };
}

const nextSend=new WeakMap<QwenAccount,number>();
async function pace(a:QwenAccount,signal:AbortSignal){
  const at=Math.max(Date.now(),nextSend.get(a)||0);
  nextSend.set(a,at+options().paceMs);
  signal.throwIfAborted();
  if(at>Date.now())await new Promise<void>((resolve,reject)=>{
    const abort=()=>{clearTimeout(timer);reject(signal.reason);};
    const timer=setTimeout(()=>{signal.removeEventListener('abort',abort);resolve();},at-Date.now());
    signal.addEventListener('abort',abort,{once:true});
  });
}
export async function qwenChat(id:string,chat:any,signal:AbortSignal,route:string,accounting?:GenerationAccounting,maxOutput?:number){
  const store=qPool(),list=candidates(id);
  if(!list.length)throw new GatewayError('No available QwenWork account for this model. Check quota and cooldowns.',503,'provider_unavailable');
  const available=new Set(list);
  const ready=store.accounts.map(a=>available.has(a));
  const manual=store.accounts.findIndex((a,i)=>a.uid===store.next&&ready[i]);
  const selected=store.accounts.findIndex(a=>a.uid===store.selected);
  const order=schedule({kind:'qwenwork',ready,manual:manual<0?null:manual,
    selected:selected<0?null:selected,rotate:store.strategy==='round_robin'},providerSchedule)
    .map(i=>store.accounts[i]);
  if(manual>=0)delete store.next;
  if(store.strategy==='round_robin')store.selected=order[0].uid;
  const retried=new Set<QwenAccount>();
  for(let position=0;position<order.length;position++){
    const a=order[position];
    signal.throwIfAborted();
    const messages=a.formats?.[id]==='anthropic/messages';
    const meta=a.catalog?.find(m=>m.id===id)??qwenModels({catalog:fallbackModels}).find(m=>m.id===id);
    const payload=providerRequest({kind:'qwenwork',model:id,chat,maxOutput,messages,
      reasoning:!!meta?.reasoning,toggle:!!meta?.toggle,effort:options().effort},providerPayload);
    let session;
    try{session=await qSession(a,route);}catch(e){
      problem(a,'Session',e instanceof GatewayError?e.status:502);
      if(a.disabled&&a!==order.at(-1))continue;
      throw e;
    }
    await pace(a,signal);
    if(!candidates(id).includes(a)||session!==a.session)continue;
    await accounting?.before(payload,undefined,undefined,accountKey(a));
    let r:Response;
    try{
      r=await pooledChat('qwenwork',session.base+(messages?'/v1/messages':'/v1/chat/completions'),
        route,signal,qwenApiHeaders(session.access,session.id,messages),payload);
    }catch(e){
      accounting?.failed();
      if(!signal.aborted){
        problem(a,'Connection',502);
        if(a!==order.at(-1))continue;
      }
      throw e;
    }
    const htmlWaf=r.ok&&(r.headers.get('content-type')||'').toLowerCase().includes('text/html');
    if(!r.ok||htmlWaf)problem(a,htmlWaf?'WAF':'Chat',htmlWaf?502:r.status);
    if(htmlWaf){
      await r.body?.cancel().catch(()=>{});accounting?.failed();
      if(a!==order.at(-1))continue;
      return new Response(JSON.stringify({error:{message:'QwenWork returned an HTML WAF challenge page.',type:'server_error',code:'waf_challenge'}}),{
        status:502,
        headers:{'content-type':'application/json'},
      });
    }
    if(r.ok){
      if(store.strategy==='failover'&&store.selected!==a.uid){store.selected=a.uid;persist();}
      if(a.failures||a.cooldown){a.failures=0;a.cooldown=0;persist();}
      return messages&&r.body?new Response(toOpenAI(r.body,id,undefined,true,'QwenWork'),{headers:{'content-type':'text/event-stream'}}):r;
    }
    const rawErr=[400,403,429].includes(r.status)?await r.clone().text().catch(()=>''):'';
    let details:any=null;
    if(rawErr)try{details=JSON.parse(rawErr);}catch{}
    const errCode=String(details?.error?.code??details?.code??'');
    const empty=r.status===402||/balance_insufficient|insufficient[_ ]balance|insufficient[_ ]quota|quota[_ ]exceeded|balance is not enough|out of credits/i.test(errCode+' '+rawErr);
    const retry=Number(r.headers.get('retry-after'))||0;
    const opts=options();
    const decision=decideQwenFailure({
      status:r.status,
      emptyBalance:empty,
      hasRetried:retried.has(a),
      hasNext:a!==order.at(-1),
      retryAfterSeconds:retry,
      failures:a.failures||0,
      rateSeconds:opts.rateSeconds,
      balanceMinutes:opts.balanceMinutes,
      now:Date.now(),
    },qwenPolicy);
    if(decision.clearSession&&a.session===session)delete a.session;
    if(decision.cooldownUntil!==null){
      a.failures=decision.nextFailures;
      a.cooldown=decision.cooldownUntil;
    }
    if(decision.action==='return'){
      if(decision.clearSession||decision.cooldownUntil!==null)persist();
      accounting?.failed();return r;
    }
    if(decision.action==='retry_auth'){
      retried.add(a);position--;persist();
      await r.body?.cancel();accounting?.failed();continue;
    }
    persist();
    await r.body?.cancel();accounting?.failed();
  }
  throw new GatewayError('QwenWork account availability changed. Retry the request.',503);
}
