import {transform,type ProviderBridge} from './native-transform';
import {GatewayError} from '../queue';

const invalid=()=>new GatewayError('Invalid native account schedule.',503,'provider_unavailable');
export type QwenPlan={kind:'qwenwork',ready:boolean[],selected:number|null,manual:number|null,rotate:boolean};
export type BuddyPlan={kind:'workbuddy',rows:[number|null,number][],mode:'sequential'|'round_robin'|'weighted',cursor:number,random:number};

export function schedule(plan:QwenPlan|BuddyPlan,bridge?:ProviderBridge):number[]{
  if(bridge){
    const order=transform(plan,bridge,invalid);
    if(!Array.isArray(order)||order.some(n=>!Number.isSafeInteger(n)||n<0)||new Set(order).size!==order.length)throw invalid();
    if(plan.kind==='workbuddy'){
      if(order.length!==1||order[0]>=plan.rows.length)throw invalid();
    }else if(order.length!==plan.ready.filter(Boolean).length||order.some(n=>!plan.ready[n]))throw invalid();
    return order;
  }
  if(plan.kind==='qwenwork'){
    const {ready,manual,selected,rotate}=plan;
    const start=manual!==null&&ready[manual]?manual:selected===null?0:selected+Number(rotate);
    const indices=ready.map((_,i)=>i);
    return [...indices.slice(start),...indices.slice(0,start)].filter(i=>ready[i]);
  }
  if(plan.mode==='sequential')return [0];
  if(plan.mode==='round_robin')return [plan.cursor%plan.rows.length];
  const weights=plan.rows.map(([credits,active])=>Math.sqrt(Math.max(1,credits??1))/(1+active));
  let draw=plan.random*weights.reduce((a,b)=>a+b,0);
  return [Math.max(0,weights.findIndex(weight=>(draw-=weight)<=0))];
}
