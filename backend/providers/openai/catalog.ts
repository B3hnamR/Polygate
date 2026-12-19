import {completeList,pickerIds,refreshRows} from './discovery';
import {cancellable} from '../../cancel';
import {networkFetch} from '../../transport';
import {GatewayError} from '../../queue';
import {readPage} from './page';
import {locateCompatiblePage,redactError} from '../../state';
import type {Provider} from '../../types';

type Connection=Pick<Provider,'baseUrl'|'apiKey'>;
function requestModels(input:Connection,routeId:string){
  return networkFetch(input.baseUrl.replace(/\/$/,'')+'/models',{
    headers:input.apiKey?{authorization:'Bearer '+input.apiKey}:{},
    signal:cancellable(15000),
  },routeId);
}

export async function compatibleCatalog(p:Provider,route:()=>string){
  let page;
  try{
    const response=await requestModels(p,route());
    if(!response.ok){
      await response.body?.cancel().catch(()=>{});
      throw Error('Catalog HTTP '+response.status);
    }
    page=await readPage(response,locateCompatiblePage);
  }catch(error){
    if(!p.models.length)throw error;
    return {found:await refreshRows([],p),authoritative:false};
  }
  return {found:await refreshRows(page.list,p),authoritative:!page.partial&&completeList(page.list)};
}

// The model IDs a compatible server lists at /models, for choosing which ones to show before (or after) the provider is saved.
export async function detectProviderModels(input:{baseUrl:string;apiKey:string;routeId:string}):Promise<string[]>{
  let r:Response;
  try{r=await requestModels(input,input.routeId);}
  catch(e:any){if(e instanceof GatewayError)throw e;throw new GatewayError(`The server could not be reached: ${redactError(String(e?.message||e)).slice(0,200)}`,502);}
  if(!r.ok){await r.body?.cancel().catch(()=>{});throw new GatewayError(`The server answered HTTP ${r.status} for its model list${r.status===401||r.status===403?'. Check the API key.':'. Check the address (it usually ends in /v1).'}`,502);}
  const page=await readPage(r,locateCompatiblePage).catch(()=>null);
  if(!page)throw new GatewayError('The server answered, but not with a model list. Check the address (it usually ends in /v1).',502);
  return pickerIds(page.list);
}
