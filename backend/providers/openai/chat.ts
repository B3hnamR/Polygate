import type {Model,Provider} from '../../types';
import type {GenerationAccounting} from '../../providers';
import {networkFetch} from '../../transport';
import {withOutputLimit} from './limits';

export function compatibleChat(p:Provider,model:Model,body:any,signal:AbortSignal,routeId:string,accounting?:GenerationAccounting){
  async function send(payload:any){
    signal.throwIfAborted();
    await accounting?.before(payload);
    signal.throwIfAborted();
    return networkFetch(p.baseUrl.replace(/\/$/,'')+'/chat/completions',{
      method:'POST',
      headers:{'content-type':'application/json',...(p.apiKey?{authorization:'Bearer '+p.apiKey}:{})},
      body:JSON.stringify({...payload,model:model.upstreamId,stream:true}),signal,
    },routeId);
  }
  return withOutputLimit(model,body,send,accounting);
}
