import catalog from '../../../shared/providers/qwenwork/catalog.json';
import {readUsage} from '../../storage/usage-lookup';
import type {QwenAccount,Model} from '../../types';
import {standaloneDatabase,settings,persist,qwenPolicy} from '../../state';
import {validateQwenOptionsPolicy} from './policy';
import {GatewayError} from '../../queue';

export const qDefaults={paceMs:500,rateSeconds:30,balanceMinutes:10,refreshMinutes:15,loginMinutes:5,
  effort:'auto',fallback:true};
export type {QOptions} from '../../../shared/contracts/qwenwork';
import type {QOptions} from '../../../shared/contracts/qwenwork';
export const options=():QOptions=>({...qDefaults,...settings.qwenwork?.options});
export function saveOptions(input:any){
  const decision=validateQwenOptionsPolicy(input,qwenPolicy);
  if(!decision.ok||!decision.options){
    if(decision.invalidKey&&decision.invalidKey!=='effort'&&decision.invalidKey!=='fallback'){
      throw new GatewayError('Invalid QwenWork setting '+decision.invalidKey,400);
    }
    throw new GatewayError('Invalid QwenWork settings.',400);
  }
  const next:QOptions=decision.options;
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
