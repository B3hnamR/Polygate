import {transform,type ProviderBridge} from '../native-transform';

type Summary={credits:number;total:number;delta:number|null};
type Failure={error:'missing'|'invalid'|'incomplete'};
type Row=[number|null,number|null,number|null,number|null];

function number(value:unknown){
  const n=Number(value);
  return Number.isFinite(n)?n:null;
}

export function buddyBalance(cn:boolean,previous:number|null,list:unknown,bridge?:ProviderBridge):Summary|Failure{
  if(!Array.isArray(list)||!list.length)return {error:'missing'};
  const rows:Row[]=[];
  for(const item of list){
    if(cn){
      rows.push([number(item?.CycleCapacitySize),number(item?.CycleCapacityRemain),
        number(item?.CapacitySize),number(item?.CapacityRemain)]);
    }else{
      if(item?.CycleRemainCapacity==null||item?.CycleTotalCapacity==null)return {error:'incomplete'};
      rows.push([number(item.CycleTotalCapacity),number(item.CycleRemainCapacity),null,null]);
    }
  }
  if(bridge){
    const invalid=()=>Error('Invalid native WorkBuddy balance reply.');
    const reply=transform({cn,previous,rows},bridge,invalid);
    if(reply?.error==='invalid'||reply?.error==='missing')return {error:reply.error};
    if(!Number.isFinite(reply?.credits)||!Number.isFinite(reply.total)
      ||(previous===null||previous===reply.credits?reply.delta!==null:
        !Number.isFinite(reply.delta)||reply.delta!==reply.credits-previous))throw invalid();
    return {credits:reply.credits,total:reply.total,delta:reply.delta};
  }
  let credits=0,total=0;
  for(const [cycle,remaining,size,available] of rows){
    const base=cn&&!(cycle!==null&&cycle>0);
    const limit=base?size:cycle,left=base?available:remaining;
    if(limit===null||left===null)return {error:'invalid'};
    total+=limit;credits+=left;
  }
  const delta=previous!==null&&previous!==credits?credits-previous:null;
  if(!Number.isFinite(credits)||!Number.isFinite(total)||(delta!==null&&!Number.isFinite(delta)))return {error:'invalid'};
  return {credits,total,delta};
}
