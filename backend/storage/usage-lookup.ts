import type {LogEntry,LogQuery} from '../logbook';
import {hasParent,parentRequest} from '../native-parent';
import {GatewayError} from '../queue';
import {drainHistory} from './native-activity';

const counter=(value:unknown)=>typeof value==='number'&&Number.isSafeInteger(value)&&value>=0;
const unavailable=()=>new GatewayError('Activity history unavailable',503,'gateway_error');

async function lookup(request: {kind:'agent'|'account',id:string}|{kind:'relays',days:number}|{kind:'logs',filter:LogQuery}){
  await drainHistory();
  const bytes=Buffer.from(JSON.stringify(request));
  const {status,data}=await parentRequest('/_v2/usage',bytes,AbortSignal.timeout(15000))
    .catch(()=>{throw unavailable();});
  if(status!==200||!data)throw unavailable();
  return data;
}

export async function recentLogs(filter:LogQuery,standalone:()=>LogEntry[]):Promise<LogEntry[]>{
  if(!hasParent())return standalone();
  const data=await lookup({kind:'logs',filter});
  if(!Array.isArray(data)||data.length>(filter.limit||200)||data.some(r=>
    !counter(r?.id)||!counter(r.time)||!['info','warn','error'].includes(r.level)||
    typeof r.message!=='string'||typeof r.source!=='string'))throw unavailable();
  return data;
}

export type RelayCounts={ok:number,refused:number,usedUp:number,redirected:number,failed:number,activeDays:number};

export async function readRelays(days:number){
  if(!hasParent())return undefined;
  const data=await lookup({kind:'relays',days});
  if(!Array.isArray(data))throw unavailable();
  const totals=new Map<string,RelayCounts>();
  for(const row of data){
    if(typeof row?.route!=='string'||totals.has(row.route)||
      !['ok','refused','usedUp','redirected','failed','activeDays'].every(key=>counter(row[key])))throw unavailable();
    const {ok,refused,usedUp,redirected,failed,activeDays}=row;
    totals.set(row.route,{ok,refused,usedUp,redirected,failed,activeDays});
  }
  return totals;
}

export async function readUsage<T>(kind:'agent'|'account',id:string,standalone:()=>T){
  if(!hasParent())return standalone();
  const data=await lookup({kind,id});
  if(!['requests','errors','input','output'].every(key=>counter(data[key])))throw unavailable();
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
