import {transform,type ProviderBridge} from '../native-transform';

export type ManagedSession = {
  status:string;
  instanceId?:string;
  model?:string;
  expiresAtMs?:number;
  position?:number;
  queueDepth?:number;
  pollAfterMs?:number;
  lastError?:string;
  heartbeatCount:number;
};

type Projection={
  status:string;
  model:string;
  clearInstance:boolean;
  expiry?:string;
  position?:number;
  queueDepth?:number;
  pollAfterMs?:number;
};

export function projectSession(session:any,model:string,now:number,ceiling:number,bridge?:ProviderBridge):Projection {
  const {status,model:reported,expires_at,expiresAt,position,queue_depth,queueDepth,
    estimated_wait_ms,estimatedWaitMs}=session??{};
  if(bridge){
    const row={status,model:reported,expires_at,expiresAt,position,queue_depth,queueDepth,estimated_wait_ms,estimatedWaitMs};
    const invalid=()=>Error('Invalid native Freebuff session update.');
    const result=transform({op:'session',row,model,now,ceiling},bridge,invalid);
    if(!result||typeof result.status!=='string'||!result.status||typeof result.model!=='string'
      ||result.clearInstance!==['ended','superseded'].includes(result.status)
      ||(result.expiry!==undefined&&typeof result.expiry!=='string')
      ||[result.position,result.queueDepth].some(n=>n!==undefined&&!Number.isFinite(n))
      ||(result.status==='queued'&&(!Number.isFinite(result.pollAfterMs)
        ||result.pollAfterMs<now+1000||result.pollAfterMs>now+ceiling)))throw invalid();
    return result;
  }
  const normalized=String(status||'none').trim().toLowerCase()||'none';
  const next:Projection={status:normalized,model:typeof reported==='string'?reported:model,
    clearInstance:normalized==='ended'||normalized==='superseded'};
  if(normalized==='queued'){
    if(typeof position==='number')next.position=position;
    const depth=queue_depth??queueDepth;
    if(typeof depth==='number')next.queueDepth=depth;
    else if(next.position!==undefined)next.queueDepth=next.position;
    const wait=Number(estimated_wait_ms??estimatedWaitMs)||5000;
    next.pollAfterMs=now+Math.min(Math.max(wait,1000),ceiling);
  }else if(normalized==='active'){
    const expiry=expires_at??expiresAt;
    if(typeof expiry==='string')next.expiry=expiry;
  }
  return next;
}

export function absorbSession(entry:ManagedSession,session:any,model:string,now:number,ceiling:number,bridge?:ProviderBridge){
  const next=projectSession(session,model,now,ceiling,bridge);
  entry.status=next.status;
  entry.model=next.model;
  entry.lastError=session?.message||session?.error||undefined;
  const id=session?.instance_id||session?.instanceId;
  if(next.clearInstance)entry.instanceId=undefined;
  else if((next.status==='active'||next.status==='queued')&&typeof id==='string')entry.instanceId=id;
  entry.expiresAtMs=next.status==='active'&&next.expiry?Date.parse(next.expiry)||undefined:undefined;
  entry.position=next.status==='queued'?next.position:undefined;
  entry.queueDepth=next.status==='queued'?next.queueDepth:undefined;
  entry.pollAfterMs=next.status==='queued'?next.pollAfterMs:undefined;
  return next.status;
}
