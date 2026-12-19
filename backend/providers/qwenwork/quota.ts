import {transform,type ProviderBridge} from '../native-transform';

type Plan=Record<string,string|boolean|number>;
type Report={plan:string;subscription:Plan;credits:number;total:number|null;exceeded:boolean;delta:number|null};
const planKeys=['name','pid','type','status','expires_at','start_at','end_at','renew_at','billing_cycle','auto_renew','tier'];
const balanceKeys=['balance','available','remaining','credits','total','used'];
const scalar=(v:unknown)=>typeof v==='string'||typeof v==='boolean'||Number.isFinite(v);
const object=(v:any)=>v!==null&&typeof v==='object'&&!Array.isArray(v);
const invalid=()=>Error('Invalid native QwenWork account report.');
function capacity(value:unknown){
  if(value==null)return null;
  const n=Number(value);
  return Number.isFinite(n)?n:'invalid';
}

export function quotaReport(data:any,previous:number|null,bridge?:ProviderBridge):Report|null{
  const plan:Plan={};
  for(const key of planKeys)if(scalar(data.plan?.[key]))plan[key]=data.plan[key];
  const q=data.quota;
  const quota={remaining:capacity(q?.remaining),available:capacity(q?.available),
    exceeded:q?.exceeded===true,total:Number.isFinite(q?.total)?q.total as number:null};
  if(bridge){
    const r=transform({op:'quota',plan,previous,quota},bridge,invalid);
    if(r?.error==='missing')return null;
    if(!object(r)||!object(r.subscription)||typeof r.plan!=='string'||typeof r.exceeded!=='boolean'
      ||!Number.isFinite(r.credits)||(r.total!==null&&!Number.isFinite(r.total))
      ||(previous===null||previous===r.credits?r.delta!==null:!Number.isFinite(r.delta)||r.delta!==r.credits-previous)
      ||Object.entries(r.subscription).some(([k,v])=>!planKeys.includes(k)||!scalar(v)))throw invalid();
    return {plan:r.plan,subscription:r.subscription,credits:r.credits,total:r.total,exceeded:r.exceeded,delta:r.delta};
  }
  const credits=quota.remaining??quota.available??(quota.exceeded?0:null);
  if(typeof credits!=='number')return null;
  const delta=previous!==null&&previous!==credits?credits-previous:null;
  if(delta!==null&&!Number.isFinite(delta))return null;
  return {plan:typeof plan.name==='string'?plan.name.trim():'',subscription:plan,credits,
    total:quota.total,exceeded:quota.exceeded||credits<=0,delta};
}

export function balanceReport(data:any,bridge?:ProviderBridge):Record<string,number>|null{
  const fields:Plan={};
  for(const key of balanceKeys)if(scalar(data[key]))fields[key]=data[key];
  const balance=bridge?transform({op:'balance',fields},bridge,invalid)?.balance:
    Object.fromEntries(Object.entries(fields).filter(([,v])=>Number.isFinite(v)));
  if(!object(balance)||Object.entries(balance).some(([k,v])=>!balanceKeys.includes(k)||!Number.isFinite(v)))throw invalid();
  return Object.keys(balance).length?balance:null;
}
