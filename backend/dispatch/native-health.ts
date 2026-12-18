import type {Model} from '../types';
import {decision} from './decision';
import {nextHealth, type Health, type Observation} from './health';

let sequence=0;
const tails=new WeakMap<Model,Promise<void>>();
const states=new Set(['available','unchecked','cooldown','unavailable']);
function valid(h:Health){
  return h && states.has(h.state) && Number.isSafeInteger(h.failCount) && h.failCount>=0
    && Number.isFinite(h.cooldownUntil) && h.cooldownUntil>=0 && h.cooldownUntil<=8.64e15;
}

export async function nativeHealth(current:Health,event:Observation,signal:AbortSignal):Promise<Health>{
  if(!valid(current) || !Number.isInteger(event.status) || event.status<0 || event.status>65535)
    throw Error('Invalid model health input');
  const {state,failCount,cooldownUntil}=current;
  const {status,quota,cooldowns,firstPause,retryAfter,now}=event;
  const result=await decision('PGH',{id:++sequence,current:{state,failCount,cooldownUntil},
    event:{status,quota,cooldowns,firstPause,retryAfter,now}},signal);
  const reply=JSON.parse(result);
  if(!valid(reply)) throw Error('Invalid model health decision');
  return {state:reply.state,failCount:reply.failCount,cooldownUntil:reply.cooldownUntil};
}

// Serialize observations for one catalog object. A replacement gets a fresh queue.
// Start the timeout on enqueue so a blocked parent cannot multiply wait times.
export function orderedHealth(model:Model,event:Observation,isCurrent:()=>boolean,
  commit:(next:Health)=>void, decide=nativeHealth){
  const signal=AbortSignal.timeout(1500);
  const prior=tails.get(model);
  const run=async()=>{
    if(!isCurrent()) return;
    const {state,failCount,cooldownUntil,checkedAt}=model;
    const snapshot={state,failCount,cooldownUntil};
    let next:Health;
    try {
      signal.throwIfAborted();
      next=await decide(snapshot,event,signal);
    } catch {
      // Health is advisory. Never turn a delivered answer into a gateway failure.
      next=nextHealth(snapshot,event);
    }
    if(!isCurrent() || model.checkedAt!==checkedAt || model.state!==state ||
       model.failCount!==failCount || model.cooldownUntil!==cooldownUntil) return;
    await commit(next);
  };
  const task=prior ? prior.then(run,run) : run();
  tails.set(model,task);
  const cleanup=()=>{if(tails.get(model)===task) tails.delete(model);};
  task.then(cleanup,cleanup);
  return task;
}
