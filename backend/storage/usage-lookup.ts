import {hasParent,parentRequest} from '../native-parent';
import {GatewayError} from '../queue';
import {drainHistory} from './native-activity';

const counter=(value:unknown)=>typeof value==='number'&&Number.isSafeInteger(value)&&value>=0;
const unavailable=()=>new GatewayError('Activity history unavailable',503,'gateway_error');

export async function readUsage<T>(kind:'agent'|'account',id:string,standalone:()=>T){
  if(!hasParent())return standalone();
  await drainHistory();
  const bytes=Buffer.from(JSON.stringify({kind,id}));
  const {status,data}=await parentRequest('/_v2/usage',bytes,AbortSignal.timeout(15000))
    .catch(()=>{throw unavailable();});
  if(status!==200||!data||!['requests','errors','input','output'].every(key=>counter(data[key])))throw unavailable();
  const {requests,errors,input,output}=data;
  if(kind==='account'){
    if(!counter(data.ms))throw unavailable();
    return {requests,errors,input,output,ms:data.ms};
  }
  if(!counter(data.last)||!Array.isArray(data.routes))throw unavailable();
  const routes=data.routes.map((row:any)=>{
    if(typeof row?.route!=='string'||!counter(row.requests))throw unavailable();
    return {route:row.route,requests:row.requests};
  });
  return {requests,errors,input,output,last:data.last,routes};
}
