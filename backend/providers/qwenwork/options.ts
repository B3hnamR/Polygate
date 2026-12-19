import catalog from './catalog.json';
import {readUsage} from '../../storage/usage-lookup';
import type {QwenAccount,Model} from '../../types';
import {standaloneDatabase,settings,persist} from '../../state';
import {GatewayError} from '../../queue';

export const qDefaults={paceMs:500,rateSeconds:30,balanceMinutes:10,refreshMinutes:15,loginMinutes:5,
  effort:'auto',fallback:true};
export type QOptions=typeof qDefaults;
export const options=():QOptions=>({...qDefaults,...settings.qwenwork?.options});
export function saveOptions(input:any){
  const next=options();
  for(const [key,min,max] of [['paceMs',100,10000],['rateSeconds',5,3600],['balanceMinutes',1,60],
    ['refreshMinutes',0,1440],['loginMinutes',1,30]] as const){
    const value=input?.[key];
    if(!Number.isInteger(value)||value<min||value>max)throw new GatewayError('Invalid QwenWork setting '+key,400);
    next[key]=value;
  }
  if(!['auto','low','medium','high','none'].includes(input.effort)||typeof input.fallback!=='boolean')throw new GatewayError('Invalid QwenWork settings.',400);
  next.effort=input.effort;next.fallback=input.fallback;
  settings.qwenwork!.options=next;persist();return next;
}

export const fallbackModels=catalog.models;
export const aliases:Record<string,string>=catalog.aliases;
export function qwenAlias(requested:string,all:Model[]){
  const p=settings.providers.find(p=>p.kind==='qwenwork'&&p.enabled);
  if(!p||!['/',':'].includes(requested[p.id.length])||requested.slice(0,p.id.length).toLowerCase()!==p.id.toLowerCase())return;
  const name=requested.slice(p.id.length+1).toLowerCase();
  const catalog=all.filter(m=>m.providerId===p.id);
  return catalog.find(m=>m.upstreamId.toLowerCase()===name||m.name.toLowerCase()===name)
    ??catalog.find(m=>m.upstreamId===aliases[name]);
}
export const accountKey=(a:QwenAccount)=>'qwenwork:'+a.uid;
export function problem(a:QwenAccount,operation:string,code:number){
  const list=a.problems??=[];
  list.unshift({time:Date.now(),operation,code});list.length=Math.min(20,list.length);
  persist();
}
export async function details(a:QwenAccount){
  const id=accountKey(a);
  const usage=await readUsage('account',id,()=>standaloneDatabase().query('SELECT COALESCE(SUM(requests),0) requests,COALESCE(SUM(errors),0) errors,COALESCE(SUM(input),0) input,COALESCE(SUM(output),0) output,COALESCE(SUM(ms),0) ms FROM usage_accounts_daily WHERE account=? AND day>=?').get(id,Math.floor(Date.now()/86400000)-29));
  return {usage,problems:a.problems||[],history:a.history,plan:a.subscription||{},balance:a.balance||{},
    expires:a.expires,sessionExpires:a.session?.expires,checked:a.checked,balanceChecked:a.balanceChecked,
    accountModels:Object.keys(a.formats||{}).length};
}
