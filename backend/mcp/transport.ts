import {networkFetch} from '../transport';
import {mcpSender} from '../providers/native-transport';

type Options={
  method?:'POST'|'GET'|'DELETE';
  headers:Record<string,string>;
  body?:string;
  signal:AbortSignal;
};

export function mcpFetch(url:string,init:Options,route:string){
  const sender=mcpSender(url,init.method??'GET',init.headers,init.body);
  return networkFetch(url,init,route,sender);
}
