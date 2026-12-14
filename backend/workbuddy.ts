import type {Provider} from './types';
import {GatewayError} from './queue';
import {networkFetch,routeForProvider} from './transport';
import {cancellable} from './cancel';

// The panel exposes separate catalogs per region. Never strip the region or
// generate cheaper/paid aliases: those IDs have different billing policies.
export function workbuddyBase(value:string) {
  let u:URL;
  try { u=new URL(value); } catch { throw new GatewayError('Enter the WorkBuddy panel URL.',400); }
  if(!['https:','http:'].includes(u.protocol)||u.username||u.password||u.search||u.hash)
    throw new GatewayError('Use an HTTP or HTTPS base URL without credentials, query or fragment.',400);
  const path=u.pathname.replace(/\/+$/,'').replace(/\/(panel|v1)$/,'');
  return u.origin+path+'/v1';
}
const text=(v:unknown)=>typeof v==='string'?v.trim().slice(0,200):'';
const count=(v:unknown)=>typeof v==='number'&&Number.isSafeInteger(v)&&v>0?v:0;
export function parseWorkbuddyCatalog(doc:any){
  if(!Array.isArray(doc?.data)||!doc.data.length)throw new GatewayError('WorkBuddy returned no models. Check the panel catalog and account availability.',502);
  const seen=new Set<string>();
  const chat=(doc.data as any[]).filter(row=>!row?.image_generation&&!row?.video_generation&&
    (!Array.isArray(row?.modalities?.output)||row.modalities.output.includes('text')));
  if(!chat.length)throw new GatewayError('The panel did not list any chat models.',502);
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
      paidVariantOf:text(row.paid_variant_of),credits:text(row.credits),promo:text(row.promo_label),promoCredits:text(row.promo_credits),
      tier:text(row.tier),vendor:text(row.vendor)};
  });
}
export async function panelRead(p:Provider,path:string,route:string,body?:object){
  const base=workbuddyBase(p.baseUrl);
  const health=path==='/healthz';
  let response:Response;
  try{
    response=await networkFetch((health||path.startsWith('/panel/api/')?base.slice(0,-3):base)+path,{
      ...(body?{method:'POST',body:JSON.stringify(body)}:{}),
      headers:{...(!health&&p.apiKey?{authorization:'Bearer '+p.apiKey}:{}),...(body?{'content-type':'application/json'}:{})},
      signal:cancellable(health?5000:15000),redirect:'error'
    },route);
  }catch(e){
    if(e instanceof GatewayError)throw e;
    throw new GatewayError('Cannot reach WorkBuddy. Check the panel address and provider route.',502);
  }
  if(!response.ok&&!(health&&response.status===503)){
    await response.body?.cancel();
    throw new GatewayError([401,403].includes(response.status)?'WorkBuddy refused the API key. Check your panel API key.':'WorkBuddy returned HTTP '+response.status+'.',502);
  }
  try{return {data:await response.json() as any,ok:response.ok};}
  catch{throw new GatewayError('WorkBuddy returned an invalid response. Check the API base URL.',502);}
}
export async function workbuddyCatalog(p:Provider,route:string){
  return parseWorkbuddyCatalog((await panelRead(p,'/models',route)).data);
}
export async function workbuddyHealth(p:Provider,route:string){
  const {data,ok}=await panelRead(p,'/healthz',route);
  if(data?.service!=='workbuddy2api')throw new GatewayError('This endpoint did not identify itself as workbuddy2api.',502);
  return {ready:ok,healthy:count(data.healthy),total:count(data.total),lowCredit:count(data.low_credit),
    zeroCredit:count(data.zero_credit),reauth:count(data.reauth_required),
    cn:data.realm_servable?.cn===true,global:data.realm_servable?.global===true};
}
export async function inspectWorkbuddy(p:Provider){
  const route=routeForProvider(p,'',true).id;
  const [catalog,health]=await Promise.all([workbuddyCatalog(p,route),workbuddyHealth(p,route).catch(()=>null)]);
  return {catalog,health,baseUrl:workbuddyBase(p.baseUrl)};
}
export async function workbuddyCapacity(p:Provider,id:string){
  if(!id||id.length>=200)throw new GatewayError('Choose a WorkBuddy model.',400);
  const {data}=await panelRead(p,'/capacity?model='+encodeURIComponent(id),routeForProvider(p,id,true).id);
  if(typeof data?.model_available_accounts!=='number')throw new GatewayError('No model capacity information.',502);
  return {available:count(data.model_available_accounts),total:count(data.available_accounts)};
}
