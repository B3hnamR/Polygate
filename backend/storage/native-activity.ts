import type {LogRow} from '../types';
import {decision} from '../dispatch/decision';

let sequence=0;
let tail=Promise.resolve();
export const drainHistory=()=>tail;

// Only fields already approved for the request log cross this channel.
// Send one entry at a time and never replay an ambiguous commit.
export function nativeRecord(row:LogRow){
  const {id,time,model,provider,protocol,route,status,ms,input,output,keyId,
    fault,detail,session,accountId}=row;
  const spent=row.spent?.map(({model,route,input,output})=>({model,route,input,output}));
  const error=Buffer.from(row.error.slice(0,800)).toString('utf8');
  const frame={op:'append',id:++sequence,now:Date.now(),row:{
    id,time,model,provider,protocol,route,status,ms,input,output,error,keyId,
    fault,detail,session,accountId,spent,
  }};
  return submit(frame);
}

export function nativeClear(){
  return submit({op:'clear',id:++sequence});
}

function submit<T extends {id:number}>(frame:T){
  const pending=tail.then(async()=>{
    const result=await decision('PGW',frame);
    if(result!=='ok')throw Error('Could not commit request history');
  });
  tail=pending.catch(()=>{});
  return pending;
}

export function nativePurge(){
  return submit({op:'purge',id:++sequence});
}

// Diagnostic telemetry remains best effort. Never recurse into logEvent on
// storage failure or hold an unlimited backlog if the disk stalls.
let outstanding=0;
function telemetry(fields:object){
  if(outstanding>=1024)return;
  outstanding++;
  void submit({...fields,id:++sequence,time:Date.now()})
    .catch(()=>{}).finally(()=>{outstanding--;});
}

export function nativeEvent(level:string,source:string,message:string,detail:string|null){
  telemetry({op:'event',level,source,message,detail});
}
export function nativeRoute(route:string,outcome:string){
  telemetry({op:'route',route,outcome});
}
