import {cancellable} from '../../cancel';
import {networkFetch} from '../../transport';
import {GatewayError} from '../../queue';
import {redactError} from '../../state';
import type {Provider} from '../../types';

type Connection=Pick<Provider,'baseUrl'|'apiKey'>;
function requestModels(input:Connection,routeId:string){
  return networkFetch(input.baseUrl.replace(/\/$/,'')+'/models',{
    headers:input.apiKey?{authorization:'Bearer '+input.apiKey}:{},
    signal:cancellable(15000),
  },routeId);
}

function modelList(data:any){
  return data?.data||data?.models;
}

// User-entered IDs are independent of selections in the detected list.
export function mergeManualIds(list:any[],p:Pick<Provider,'selected'|'models'>){
  const keep=p.selected?.length?new Set(p.selected):null;
  const found=keep?list.filter(x=>keep.has(x?.id??x)):list;
  const listed=new Set(found.map(x=>x?.id??x));
  const manual=[...new Set(p.models)].filter(id=>!listed.has(id));
  return [...found,...manual.map(id=>({id}))];
}

export async function compatibleCatalog(p:Provider,route:()=>string){
  try{
    const response=await requestModels(p,route());
    if(!response.ok){
      await response.body?.cancel().catch(()=>{});
      throw Error('Catalog HTTP '+response.status);
    }
    const list=modelList(await response.json());
    if(!Array.isArray(list))throw Error('Catalog response has no model list');
    return {found:mergeManualIds(list,p),authoritative:true};
  }catch(error){
    if(!p.models.length)throw error;
    return {found:mergeManualIds([],p),authoritative:false};
  }
}

// The model IDs a compatible server lists at /models, for choosing which ones to show before (or after) the provider is saved.
export async function detectProviderModels(input:{baseUrl:string;apiKey:string;routeId:string}):Promise<string[]>{
  let r:Response;
  try{r=await requestModels(input,input.routeId);}
  catch(e:any){if(e instanceof GatewayError)throw e;throw new GatewayError(`The server could not be reached: ${redactError(String(e?.message||e)).slice(0,200)}`,502);}
  if(!r.ok){await r.body?.cancel().catch(()=>{});throw new GatewayError(`The server answered HTTP ${r.status} for its model list${r.status===401||r.status===403?'. Check the API key.':'. Check the address (it usually ends in /v1).'}`,502);}
  const data:any=await r.json().catch(()=>null);const list=modelList(data);
  if(!Array.isArray(list))throw new GatewayError('The server answered, but not with a model list. Check the address (it usually ends in /v1).',502);
  return [...new Set<string>(list.map((x:any)=>x?.id??x).filter((x:unknown):x is string=>typeof x==='string'&&!!x.trim()&&x.length<200))].sort((a,b)=>a.localeCompare(b));
}
