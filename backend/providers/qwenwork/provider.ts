import {createHash,randomUUID} from 'node:crypto';
import type {Provider,QwenAccount} from '../../types';
import type {GenerationAccounting} from '../../providers';
import {GatewayError} from '../../queue';
import {networkFetch,routeForProvider} from '../../transport';
import {accountKey,aliases,fallbackModels,options,problem} from './options';
import {persist} from '../../state';
import {toOpenAI} from '../zai/provider';
import {accountRead,qPool,qSession,usable} from './auth';
export {qwenAccounts} from './auth';

export function qwenModels(data:any){
  const models=new Map<string,any>();
  if(!Array.isArray(data?.catalog))throw new GatewayError('QwenWork catalog unavailable.',502);
  for(const entry of data.catalog){
    const id=entry?.key;
    if(!entry||entry.enable===false||typeof id!=='string'||!id||id.length>=200||/\s/.test(id)||models.has(id)&&!entry.frontier)continue;
    const format=entry.format||(/^(qwen4-max|minimax-m4|minimax-m3\.1-flash)$/.test(id)?'anthropic/messages':'openai/chat-completions');
    if(!['openai/chat-completions','anthropic/messages'].includes(format))continue;
    const defaults=fallbackModels.find(m=>m.key===id);
    const name=entry.i18n?.display_name?.en??defaults?.i18n.display_name.en;
    const effort=entry.model_params?.reasoning_effort??entry.thinking_config?.effort??defaults?.thinking_config.effort;
    const vision=entry.is_vl??defaults?.is_vl??false;
    models.set(id,{id,name:typeof name==='string'?name:id,format,region:format==='anthropic/messages'?'Messages':'Chat',
      aliases:Object.keys(aliases).filter(k=>aliases[k]===id),effort:typeof effort==='string'?effort:'',
      toggle:entry.supports_thinking_toggle??['glm-5.3','glm-5.3-flash'].includes(id),
      context_length:Number(entry.max_input_tokens)||defaults?.max_input_tokens||0,maxOutput:Number(entry.max_output_tokens)||0,
      credits:typeof entry.price_factor==='number'?'×'+entry.price_factor:'',vendor:'QwenWork',
      reasoning:entry.is_reasoning!==false,tool_call:entry.supports_tools!==false,modalities:vision?{input:['text','image']}:undefined});
  }
  if(!models.size)throw new GatewayError('QwenWork returned no supported models. Check plan access.',502);
  return [...models.values()];
}
export async function qwenCatalog(route:string){
  const accounts=qPool().accounts.filter(a=>!a.disabled&&!a.paused);
  if(!accounts.length)throw new GatewayError('Add or resume a QwenWork account first.',400);
  const results=await Promise.allSettled(accounts.map(async a=>{
    try{return qwenModels(await accountRead(a,route,'/api/desktop/chat-modes'));}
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
  return {catalog,health:{healthy:all.filter(usable).length,total:all.length,lowCredit:all.filter(a=>a.credits!==null&&a.credits>0&&a.credits<10).length,
    zeroCredit:all.filter(a=>a.credits===0).length,reauth:all.filter(a=>a.disabled).length}};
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

function blocks(content:any){
  if(typeof content==='string')return content?[{type:'text',text:content}]:[];
  if(!Array.isArray(content))return [];
  return content.map((b:any)=>{
    if(typeof b==='string')return {type:'text',text:b};
    if(b?.type==='text'||b?.type==='input_text')return {type:'text',text:String(b.text??'')};
    if(b?.type==='image_url'){
      const url=b.image_url?.url||b.image_url;
      const data=typeof url==='string'?/^data:(image\/[\w.+-]+);base64,(.+)$/.exec(url):null;
      if(data)return {type:'image',source:{type:'base64',media_type:data[1],data:data[2]}};
      if(typeof url==='string'&&/^https?:\/\//.test(url))return {type:'image',source:{type:'url',url}};
    }
    throw new GatewayError('Unsupported QwenWork content block.',400);
  });
}
export function qwenMessages(model:string,chat:any){
  const messages:any[]=[],system:any[]=[];
  for(const m of chat.messages){
    let content:any[]=blocks(m.content);
    if(['system','developer'].includes(m.role)){system.push(...content);continue;}
    const role=m.role==='assistant'?'assistant':'user';
    if(m.role==='tool')content=[{type:'tool_result',tool_use_id:m.tool_call_id,content:content.length?content:[{type:'text',text:''}]}];
    for(const call of m.tool_calls||[]){
      let input;
      try{
        const raw=call.function?.arguments;
        input=typeof raw==='string'?JSON.parse(raw||'{}'):raw??{};
        if(!input||typeof input!=='object'||Array.isArray(input))input={value:input};
      }catch{throw new GatewayError('Invalid tool arguments.',400);}
      content.push({type:'tool_use',id:call.id,name:call.function?.name,input});
    }
    if(!content.length)content=[{type:'text',text:''}];
    if(messages.at(-1)?.role===role)messages.at(-1).content.push(...content);
    else messages.push({role,content});
  }
  const out:any={model,messages,stream:true,max_tokens:chat.max_tokens??chat.max_completion_tokens??16384};
  if(system.length)out.system=system;
  if(chat.stop)out.stop_sequences=[chat.stop].flat();
  if(chat.response_format&&chat.response_format.type!=='text')throw new GatewayError('This Messages model does not support response_format.',400);
  for(const key of ['temperature','top_p','thinking'])if(chat[key]!=null)out[key]=chat[key];
  if(model==='qwen4-max'&&['low','medium','high'].includes(chat.reasoning_effort))out.output_config={effort:chat.reasoning_effort};
  if(chat.tools?.length){
    out.tools=chat.tools.map(({function:f}:any)=>({name:f.name,description:f.description,input_schema:f.parameters||{type:'object',properties:{}}}));
    const choice=chat.tool_choice;
    if(choice)out.tool_choice=choice.function?{type:'tool',name:choice.function.name}:{type:choice==='required'?'any':choice};
  }
  return out;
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
  const manual=store.accounts.findIndex(a=>a.uid===store.next&&list.includes(a));
  if(manual>=0)delete store.next;
  const index=store.accounts.findIndex(a=>a.uid===store.selected);
  const start=manual>=0?manual:index<0?0:index+(store.strategy==='round_robin'?1:0);
  const order=[...store.accounts.slice(start),...store.accounts.slice(0,start)].filter(a=>list.includes(a));
  if(store.strategy==='round_robin')store.selected=order[0].uid;
  const retried=new Set<QwenAccount>();
  for(let position=0;position<order.length;position++){
    const a=order[position];
    signal.throwIfAborted();
    const messages=a.formats?.[id]==='anthropic/messages';
    const meta=a.catalog?.find(m=>m.id===id)??qwenModels({catalog:fallbackModels}).find(m=>m.id===id);
    const input={...chat};
    const effort=options().effort;
    if(input.reasoning_effort==null&&input.thinking==null&&meta?.reasoning&&effort!=='auto')input.reasoning_effort=effort;
    if(meta?.toggle&&input.thinking==null&&input.reasoning_effort)input.thinking=input.reasoning_effort==='none'?{type:'disabled'}:{type:'enabled',clear_thinking:false};
    const payload=messages?qwenMessages(id,input):{...input,model:id,stream:true,stream_options:{...chat.stream_options,include_usage:true}};
    if(payload.max_completion_tokens!=null){payload.max_tokens??=payload.max_completion_tokens;delete payload.max_completion_tokens;}
    if(maxOutput&&maxOutput>0&&typeof payload.max_tokens==='number'&&payload.max_tokens>maxOutput)payload.max_tokens=maxOutput;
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
      r=await networkFetch(session.base+(messages?'/v1/messages':'/v1/chat/completions'),{
        method:'POST',signal,redirect:'error',body:JSON.stringify(payload),
        headers:qwenApiHeaders(session.access,session.id,messages),
      },route);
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
    if(!empty&&![401,429].includes(r.status)){accounting?.failed();return r;}
    if(r.status===401){
      if(a.session===session)delete a.session;
      if(!retried.has(a)){
        retried.add(a);position--;persist();
        await r.body?.cancel();accounting?.failed();continue;
      }
    }
    else{
      const retry=Number(r.headers.get('retry-after'))||0;
      if(empty)a.failures=(a.failures||0)+1;
      const seconds=!empty?options().rateSeconds:Math.min(3600,options().balanceMinutes*60*2**((a.failures||1)-1));
      a.cooldown=Date.now()+1000*Math.max(seconds,retry);
    }
    persist();
    if(a===order.at(-1)){accounting?.failed();return r;}
    await r.body?.cancel();accounting?.failed();
  }
  throw new GatewayError('QwenWork account availability changed. Retry the request.',503);
}
