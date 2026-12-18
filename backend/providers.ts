import { createHash, randomBytes, timingSafeEqual } from 'node:crypto';
import { providerData, settings, models, saveModel, removeModel, usagePenalties, redactError } from './state';
import { cancellable } from './cancel';
import { networkFetch, routeContext, routeForProvider } from './transport';
import { GatewayError } from './queue';
import { serve } from './serve';
import {qwenCatalog,qwenChat} from './providers/qwenwork/provider';
import { workbuddyChat, workbuddyCatalog } from './providers/workbuddy/provider';
import { kiloCatalog, kiloChat } from './providers/kilo/provider';
import { zaiCatalog, zaiChat } from './providers/zai/provider';
import { deepaiCatalog, deepaiChat } from './providers/deepai/provider';
import { freebuffCatalog, freebuffChat } from './providers/freebuff/provider';
import { logEvent } from './logbook';
import type { Provider, Model } from './types';
process.env.AUTO_UPDATE='0';
process.env.OPENCODE_BRIDGE_STATE_DIR=providerData('opencode')+'/bridge';
process.env.OPENCODE_CACHE_DIR=providerData('opencode')+'/bridge/cache';
process.env.ZEN_PROXY_CONFIG=providerData('opencode')+'/unused-protocol-settings.json';
const bridge=require('../vendor/bridge/server.js');
const proxy=require('../vendor/bridge/proxy.js');
proxy.netFetch=(url:any,init:any)=>networkFetch(url,init);
let bridgeUrl='', bridgeSecret=''; let bridgeServer:ReturnType<typeof serve>|undefined; let discovery:Promise<void>|undefined;
export const identityState=()=>bridge.identity.getState();
// The OpenCode version the bridge presents to OpenCode Free (its identity recipe); the agent's engine must run the same one. Tests set it.
let presentedOverride:string|undefined;
export const presentedOpenCodeVersion=()=>presentedOverride??String(bridge.identity.getRecipe()?.version||'');
export const __setPresentedVersion=(v?:string)=>{presentedOverride=v;};
export async function syncIdentity(){
  const free=settings.providers.find(p=>p.kind==='free'&&p.enabled);
  if(free)return await routeContext.run({routeId:catalogRoute(free),providerKind:'free'},()=>bridge.identity.refresh({force:true}));
  return await bridge.identity.refresh({force:true});
}
export async function initBridge(){
  if(bridgeUrl)return;
  const secret=randomBytes(32).toString('hex');
  bridgeServer=serve((req,res)=>{
    const supplied=req.headers['x-polygate-bridge'];
    if(bridgeSecret!==secret||typeof supplied!=='string'||!/^[a-f0-9]{64}$/.test(supplied)||!timingSafeEqual(Buffer.from(supplied),Buffer.from(secret))){res.writeHead(401,{'content-type':'application/json','cache-control':'no-store'});res.end(JSON.stringify({error:{message:'Internal bridge authentication required',type:'authentication_error'}}));return;}
    if(req.method!=='POST'||req.url!=='/v1/chat/completions'){res.writeHead(404);res.end();return;}
    delete req.headers['x-polygate-bridge'];
    return routeContext.run({routeId:String(req.headers['x-polygate-route']||settings.routeId),requestId:String(req.headers['x-polygate-request']||'')||undefined},()=>bridge.handleRequest(req,res));
  },0);
  bridgeSecret=secret;
  bridgeUrl=`http://127.0.0.1:${bridgeServer.port}`;
}
export function stopBridge(){const server=bridgeServer;bridgeServer=undefined;bridgeUrl='';bridgeSecret='';server?.stop(true);}
export function codingScore(id:string){let score=50;if(/coder|code|deepseek|qwen|glm/i.test(id))score+=15;if(/reason|thinking/i.test(id))score+=8;if(/flash|mini|light/i.test(id))score-=4;const n=Number(id.match(/(\d+)b(?:\b|-)/i)?.[1]);if(n>=70)score+=10;return score;}
export function rankedModels(){const penalty=usagePenalties();return [...models.values()].filter(m=>settings.providers.some(p=>p.id===m.providerId&&p.enabled)).sort((a,b)=>{const ca=a.cooldownUntil>Date.now()?1:0,cb=b.cooldownUntil>Date.now()?1:0;return ca-cb||a.priority-b.priority||(b.score-(penalty.get(b.id)||0))-(a.score-(penalty.get(a.id)||0))||(a.latency||1e9)-(b.latency||1e9);});}
const ABSENT='Absent from latest provider catalog';
// Providers whose catalog could not be read on the last refresh, with the reason; a successful refresh clears the entry.
const catalogErrors=new Map<string,string>();
export const catalogProblems=()=>[...catalogErrors].map(([providerId,error])=>({providerId,error}));
export async function discover(providerId?: string){
  if(!providerId&&discovery)return discovery;
  const run=async()=>{await initBridge();const errors:string[]=[];
    for(const p of settings.providers.filter(p=>p.enabled&&(!providerId||p.id===providerId))){
      try{
        let found:any[]=[];let authoritative=true;
        if(p.kind==='free'){await routeContext.run({routeId:catalogRoute(p),providerKind:'free'},()=>bridge.discoverModels({strict:true}));found=bridge.__getDiscoveryState().activeModels.map((x:any)=>typeof x==='string'?{id:x}:x);}
        else if(p.kind==='qwenwork'){
          const catalog=await qwenCatalog(catalogRoute(p));
          if(!settings.providers.includes(p)||!p.enabled)continue;
          found=catalog.filter(m=>!p.selected?.length||p.selected.includes(m.id));
        }
        else if(p.kind==='workbuddy'){
          const config=JSON.stringify([p.baseUrl,p.apiKey,p.selected]);
          const catalog=await workbuddyCatalog(p,catalogRoute(p));
          if(!settings.providers.includes(p)||!p.enabled||config!==JSON.stringify([p.baseUrl,p.apiKey,p.selected]))continue;
          const keep=p.selected?.length?new Set(p.selected):null;
          // Explicitly paid alternatives must be chosen by the user.
          found=catalog.filter(m=>keep?keep.has(m.id):!m.paidVariantOf);
        }
        else if(p.kind==='openai'){
          try{const r=await networkFetch(p.baseUrl.replace(/\/$/,'')+'/models',{headers:p.apiKey?{authorization:`Bearer ${p.apiKey}`}:{},signal:cancellable(15000)},catalogRoute(p));if(!r.ok)throw new Error(`Catalog HTTP ${r.status}`);const data:any=await r.json();const list=data.data||data.models;if(!Array.isArray(list))throw new Error('Catalog response has no model list');found=list;
            // Only the models the user chose from the server's list; the ones typed under Model IDs are added below either way.
            if(p.selected?.length){const keep=new Set(p.selected);found=found.filter((x:any)=>keep.has(x?.id??x));}}
          catch(e){if(!p.models.length)throw e;authoritative=false;}
          const listed=new Set(found.map(x=>x?.id??x));found=[...found,...p.models.filter(id=>!listed.has(id)).map(id=>({id}))];
        }
        // A failed fetch leaves the catalog and the models already listed untouched (the error is reported below).
        else if(p.kind==='kilo')found=await kiloCatalog(p,catalogRoute(p));
        else if(p.kind==='zai')found=zaiCatalog();
        else if(p.kind==='deepai')found=await deepaiCatalog(p,catalogRoute(p));
        else if(p.kind==='freebuff')found=freebuffCatalog();
        else found=p.models.map(id=>({id}));
        // Catalogs that fully enumerate their models: anything missing is gone,
        // not merely unlisted, so a retired model is dropped instead of being
        // kept forever as an "unavailable" row the user cannot act on.
        const freeCatalog=p.kind==='qwenwork'||p.kind==='workbuddy'||p.kind==='free'||p.kind==='kilo'||p.kind==='zai'||p.kind==='deepai'||p.kind==='freebuff';
        if(!found.length&&p.models.length&&!freeCatalog)found=p.models.map(id=>({id}));
        if(!found.length&&!freeCatalog)throw new Error(p.kind==='opencode'?'List this OpenCode server\'s provider/model IDs in Model IDs':'Provider returned an empty catalog; existing models were kept');
        // A malformed response must not partially replace a previously usable free catalog.
        if(freeCatalog&&found.some(x=>typeof(x?.id??x)!=='string'||!(x?.id??x).trim()))throw new Error('Provider catalog contains an invalid model ID');
        const seen=new Set<string>();
        for(const x of found){const upstreamId=x.id||x;if(typeof upstreamId!=='string')continue;const id=p.id+'/'+upstreamId;seen.add(id);const prior=models.get(id);const facts=p.kind==='free'?bridge.identity.getModelFacts(upstreamId):null;
          // Whether it takes images is known only when the catalog lists its input kinds; otherwise it stays unknown (and never excludes the model).
          const inputs=x.modalities?.input??x.architecture?.input_modalities??x.input_modalities;const images=Array.isArray(inputs)?inputs.some((v:unknown)=>/^image(\/|$)/i.test(String(v))):facts?.images;
          const info={name:x.name||facts?.name||upstreamId,context:x.context_length||facts?.context||0,output:facts?.maxOutput||x.maxOutput||0,reasoning:!!(facts?.reasoning||x.reasoning),tools:x.tool_call!==false,...(images!==undefined?{images}:{})};
          if(!prior){saveModel({id,upstreamId,providerId:p.id,...info,state:'unchecked',latency:0,score:codingScore(id),priority:p.kind==='kilo'?150:100,failCount:0,cooldownUntil:0,checkedAt:0,error:''});continue;}
          // Catalog facts refresh each pass; priority, score and measured health stay. A model that returns to the catalog is retried.
          const returned=prior.state==='unavailable'&&prior.error===ABSENT;
          saveModel({...prior,...info,context:info.context||prior.context,output:info.output||prior.output,reasoning:(p.kind==='workbuddy'||p.kind==='qwenwork')?info.reasoning:info.reasoning||prior.reasoning,...(returned?{state:'unchecked' as const,error:''}:{})});
        }
        if(authoritative)for(const m of models.values())if(m.providerId===p.id&&!seen.has(m.id)){
          // A model the user left out of this provider's list is removed, not shown as unavailable.
          if(freeCatalog||p.selected?.length){removeModel(m.id);continue;}
          // OpenAI-compatible catalogs can be partial. Don't let an omission override a recent successful chat/check.
          if(p.kind==='openai'&&m.state==='available'&&m.checkedAt>Date.now()-7*86400000)continue;
          m.state='unavailable';m.error=ABSENT;saveModel(m);
        }
        catalogErrors.delete(p.id);
      }catch(e){catalogErrors.set(p.id,redactError(String(e)).slice(0,240));errors.push(p.name+': '+String(e));logEvent('warn','models',`${p.name} catalog could not be read: ${String(e)}`,{provider:p.id});}
    }
    const listed=[...models.values()].filter(m=>m.state!=='unavailable'&&settings.providers.some(p=>p.id===m.providerId&&p.enabled)).length;
    logEvent('info','models',`Model catalog refreshed: ${listed} model(s) listed`,{providers:settings.providers.filter(p=>p.enabled).map(p=>p.name),errors:errors.length||undefined});
    if(errors.length)throw new GatewayError(errors.join('; '),502,'catalog_error');
  };
  if(providerId)return run();
  discovery=run().finally(()=>{discovery=undefined;});return discovery;
}
// The model IDs a compatible server lists at /models, for choosing which ones to show before (or after) the provider is saved.
export async function detectProviderModels(input:{baseUrl:string;apiKey:string;routeId:string}):Promise<string[]>{
  let r:Response;
  try{r=await networkFetch(input.baseUrl.replace(/\/$/,'')+'/models',{headers:input.apiKey?{authorization:`Bearer ${input.apiKey}`}:{},signal:cancellable(15000)},input.routeId);}
  catch(e:any){if(e instanceof GatewayError)throw e;throw new GatewayError(`The server could not be reached: ${redactError(String(e?.message||e)).slice(0,200)}`,502);}
  if(!r.ok){await r.body?.cancel().catch(()=>{});throw new GatewayError(`The server answered HTTP ${r.status} for its model list${r.status===401||r.status===403?'. Check the API key.':'. Check the address (it usually ends in /v1).'}`,502);}
  const data:any=await r.json().catch(()=>null);const list=data?.data||data?.models;
  if(!Array.isArray(list))throw new GatewayError('The server answered, but not with a model list. Check the address (it usually ends in /v1).',502);
  return [...new Set<string>(list.map((x:any)=>x?.id??x).filter((x:unknown):x is string=>typeof x==='string'&&!!x.trim()&&x.length<200))].sort((a,b)=>a.localeCompare(b));
}
// Catalog and identity reads obey the same enabled/paused route policy as chat.
// Every route of the provider paused is the user's choice: then nothing is sent at all, not even a model list through the global route.
const catalogRoute=(p:Provider)=>routeForProvider(p,'',true).id;
// Optional inference-only accounting. before() is synchronous and may reject dispatch; failed()
// preserves usage from a consumed refusal before the adapter changes/retries its payload.
// Adapters that translate the prompt can supply its input estimate and the route selected for this dispatch.
export type GenerationAccounting={before:(chat:any,inputTokens?:number,routeName?:string,accountId?:string)=>void | Promise<void>;failed:(usage?:unknown)=>void};
export async function providerChat(p:Provider,model:Model,body:any,signal:AbortSignal,routeId:string,session:string,requestId='',accounting?:GenerationAccounting):Promise<Response>{
  if(p.kind==='free'){
    if(!bridgeUrl||!bridgeSecret)throw new GatewayError('The internal Free bridge is not running',503,'provider_unavailable');
    return fetch(bridgeUrl+'/v1/chat/completions',{method:'POST',redirect:'error',headers:{'content-type':'application/json','x-polygate-bridge':bridgeSecret,'x-polygate-route':routeId,'x-session-id':session,...(requestId?{'x-polygate-request':requestId}:{})},body:JSON.stringify({...body,model:model.upstreamId,stream:true}),signal});
  }
  if(p.kind==='opencode')return routeContext.run({routeId,requestId:requestId||undefined,providerKind:p.kind},()=>realOpenCode(p,model,body,signal,routeId));
  if(p.kind==='kilo')return routeContext.run({routeId,requestId:requestId||undefined,providerKind:p.kind},()=>kiloChat(p,model,body,signal,routeId,accounting));
  if(p.kind==='zai')return routeContext.run({routeId,requestId:requestId||undefined,providerKind:p.kind},()=>zaiChat(p,model,body,signal,accounting));
  if(p.kind==='qwenwork')return routeContext.run({routeId,requestId:requestId||undefined,providerKind:p.kind},()=>qwenChat(model.upstreamId,body,signal,routeId,accounting,model.output));
  if(p.kind==='workbuddy')return routeContext.run({routeId,requestId:requestId||undefined,providerKind:p.kind},()=>workbuddyChat(model.upstreamId,body,signal,routeId,accounting,model.output));
  if(p.kind==='deepai')return routeContext.run({routeId,requestId:requestId||undefined,providerKind:p.kind},()=>deepaiChat(p,model,body,signal,routeId,session,accounting));
  if(p.kind==='freebuff')return routeContext.run({routeId,requestId:requestId||undefined,providerKind:p.kind},()=>freebuffChat(p,model,body,signal,routeId,accounting));
  const send=async (b:any)=>{await accounting?.before(b);return networkFetch(p.baseUrl.replace(/\/$/,'')+'/chat/completions',{method:'POST',headers:{'content-type':'application/json',...(p.apiKey?{authorization:`Bearer ${p.apiKey}`}:{})},body:JSON.stringify({...b,model:model.upstreamId,stream:true}),signal},routeId);};
  return routeContext.run({routeId,requestId:requestId||undefined,providerKind:p.kind},()=>withOutputLimit(model,body,send,accounting));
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
  const first=keys.length&&m.output>0&&keys.some(k=>body[k]>m.output)?{...body,...clamp(body,m.output)}:body;
  const r=await send(first);
  if(r.status!==400||!keys.length)return r;
  const text=await r.text().catch(()=>'');const again=()=>new Response(text,{status:400,headers:{'content-type':r.headers.get('content-type')||'application/json'}});
  if(accounting){let usage;try{usage=JSON.parse(text)?.usage;}catch{}accounting.failed(usage);}
  if(!refusesOutput(text))return again();
  const requested=Math.max(...keys.map(k=>first[k]));
  const named=namedOutputLimit(text),next=named>0&&named<requested?named:Math.min(8192,requested-1);
  if(next<256||next>=requested)return again();
  const retry=await send({...first,...clamp(first,next)});
  if(retry.ok){m.output=next;saveModel(m);logEvent('info','models',`${m.id} refused ${requested} output tokens; it was asked again with ${next}, and Polygate keeps that limit for it`,{model:m.id});}
  return retry;
}
// Usage as the provider reported it: a counter it left out stays out, so accounting never mistakes "not reported" for a reported zero.
export const reported=(u:Record<string,unknown>)=>{const out=Object.fromEntries(Object.entries(u).filter(([,v])=>typeof v==='number'&&Number.isFinite(v)&&v>=0));return Object.keys(out).length?out:undefined;};
async function realOpenCode(p:Provider,m:Model,body:any,signal:AbortSignal,routeId:string){
  const slash=m.upstreamId.indexOf('/');if(slash<0)throw new GatewayError('OpenCode server models must be provider/model IDs',400);
  const base=p.baseUrl.replace(/\/$/,'');const headers={'content-type':'application/json',...(p.apiKey?{authorization:`Basic ${Buffer.from('opencode:'+p.apiKey).toString('base64')}`}:{})};
  const r=await networkFetch(base+'/session',{method:'POST',headers,body:JSON.stringify({title:'Polygate request'}),signal},routeId);if(!r.ok)return r;const s:any=await r.json();const sessionUrl=base+`/session/${encodeURIComponent(s.id)}`;
  try{
    const payload={model:{providerID:m.upstreamId.slice(0,slash),modelID:m.upstreamId.slice(slash+1)},tools:{},parts:[{type:'text',text:body.messages.map((x:any)=>`${x.role}: ${typeof x.content==='string'?x.content:JSON.stringify(x.content)}`).join('\n\n')}]};
    const reply=await networkFetch(sessionUrl+'/message',{method:'POST',headers,body:JSON.stringify(payload),signal},routeId);if(!reply.ok)return reply;const data:any=await reply.json();
    const text=(data.parts||[]).filter((x:any)=>x.type==='text').map((x:any)=>x.text).join('');
    const chunks=[{id:'chatcmpl-'+crypto.randomUUID(),choices:[{index:0,delta:{role:'assistant',content:text},finish_reason:null}]},{choices:[{index:0,delta:{},finish_reason:'stop'}],usage:reported({prompt_tokens:data.info?.tokens?.input,completion_tokens:data.info?.tokens?.output})}];
    return new Response(chunks.map(x=>`data: ${JSON.stringify(x)}\n\n`).join('')+'data: [DONE]\n\n',{headers:{'content-type':'text/event-stream'}});
  }finally{
    // Every request owns a throwaway session on the user's server; remove it without delaying or failing the reply.
    networkFetch(sessionUrl,{method:'DELETE',headers,signal:AbortSignal.timeout(5000)},routeId).then(x=>x.body?.cancel().catch(()=>{}),()=>{});
  }
}
export function sessionFor(key:string,messages:any[],headers:Record<string,any>){
  const supplied=headers['x-session-id']||headers['x-conversation-id']||headers['x-session-affinity'];
  // Agents share one leading system prompt across chats, so the first user turn is what identifies a conversation.
  const anchor=messages.find(m=>m?.role==='user')??messages[0];
  return 'polygate-'+createHash('sha256').update(key+'|'+(supplied||JSON.stringify(anchor))).digest('hex').slice(0,32);
}
