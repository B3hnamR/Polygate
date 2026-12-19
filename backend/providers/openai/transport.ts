import {networkFetch} from '../../transport';
import {nativeSender} from '../native-transport';

export function compatibleFetch(url:string,token:string|undefined,routeId:string,signal:AbortSignal,chat?:string){
  const headers:Record<string,string>={};
  if(token)headers.authorization='Bearer '+token;
  if(chat!==undefined)headers['content-type']='application/json';
  const init=chat===undefined?{headers,signal}:{headers,signal,method:'POST',body:chat};
  // Only networkFetch can select the exit. Never retry through another
  // transport after sending a request, even if the private connection is lost.
  return networkFetch(url,init,routeId,nativeSender(url,token,chat));
}
