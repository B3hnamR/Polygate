import {pooledChat,workbuddySender,type WorkbuddyOperation} from '../native-transport';
import type {Provider,BuddyAccount} from '../../types';
import {GatewayError} from '../../queue';
import {routeForProvider,networkFetch} from '../../transport';
import {buddyBalance} from './balance';
import {computeWorkbuddyTokenExpiry,validateWorkbuddySchedule} from './policy';
import {settings,persist,workbuddyBalance,workbuddyPolicy} from '../../state';
import {cancellable} from '../../cancel';

type Site=BuddyAccount['site'];
const origins={intl:'https://www.codebuddy.ai',cn:'https://www.workbuddy.cn',workbuddy:'https://www.workbuddy.ai'};
const authOrigin=(site:Site)=>site==='cn'?'https://copilot.tencent.com':origins[site];
export const region=(a:BuddyAccount)=>a.site==='cn'?'cn':'global';
export const pool=()=>settings.workbuddy??={accounts:[],strategy:'weighted'};
export const eligible=(a:BuddyAccount)=>!a.paused&&!a.disabled;
const expireLogins=()=>{
  for(const [id,s] of sessions)if(s.expires<=Date.now())sessions.delete(id);
};
const invalid=()=>new GatewayError('Invalid WorkBuddy account operation.',400);
const sessions=new Map<string,{state:string;site:Site;route:string;expires:number;busy:boolean;token?:any}>();
const refreshes=new WeakMap<BuddyAccount,Promise<void>>();
export const active=new WeakMap<BuddyAccount,number>();

async function rpc(url:string,route:string,body?:object,token='',refresh='',pending=false,op?:WorkbuddyOperation){
  const payload=body?JSON.stringify(body):undefined;
  const headers={'content-type':'application/json','x-domain':new URL(url).hostname,
    ...(token?{authorization:'Bearer '+token}:{}),...(refresh?{'x-refresh-token':refresh}:{})};
  let r:Response;
  try{
    r=await networkFetch(url,{method:body?'POST':'GET',body:payload,headers,redirect:'error',signal:cancellable(20000)},
      route,op?workbuddySender(url,op,headers,payload):undefined);
  }catch(e){if(e instanceof GatewayError)throw e;throw new GatewayError('Cannot reach WorkBuddy. Check your route.',502);}
  const data:any=await r.json().catch(()=>null);
  if(pending&&[11217,12151].includes(data?.code))return null;
  if(!r.ok||!data||data.code&&data.code!==0)throw new GatewayError('WorkBuddy request failed (HTTP '+r.status+
    (Number.isInteger(data?.code)?', code '+data.code:'')+').',r.status===401?401:502);
  return data.data??data;
}
function tokens(d:any,old=''){
  if(!d?.accessToken||typeof d.accessToken!=='string')throw new GatewayError('WorkBuddy did not return an access token.',502);
  return {token:d.accessToken,refresh:typeof d.refreshToken==='string'&&d.refreshToken||old,
    expires:computeWorkbuddyTokenExpiry(d.expiresIn,Date.now(),workbuddyPolicy)};
}
export async function authorize(a:BuddyAccount,route:string){
  if(a.expires>Date.now()+60000)return;
  if(!a.refresh){a.disabled=true;persist();throw new GatewayError('Sign in to WorkBuddy again.',401);}
  let task=refreshes.get(a);
  if(!task){
    const original=a.token;
    task=rpc(origins[a.site]+'/v2/plugin/auth/token/refresh',route,{},a.token,a.refresh,false,'tokenRefresh').then(d=>{
      if(a.token!==original)return;
      Object.assign(a,tokens(d,a.refresh));persist();
    }).catch(e=>{
      if(e.status===401&&a.token===original){a.disabled=true;persist();}
      throw e;
    }).finally(()=>refreshes.delete(a));
    refreshes.set(a,task);
  }
  await task;
}
export async function config(a:BuddyAccount,route:string){
  await authorize(a,route);
  return rpc(origins[a.site]+'/v3/config',route,undefined,a.token,'',false,'config');
}
export function completion(a:BuddyAccount,route:string,body:object,signal:AbortSignal){
  return pooledChat('workbuddy',origins[a.site]+'/v2/chat/completions',route,signal,
    {authorization:'Bearer '+a.token,'content-type':'application/json',accept:'text/event-stream','x-domain':new URL(origins[a.site]).hostname},
    body);
}
export async function balance(a:BuddyAccount,route:string){
  await authorize(a,route);
  const wall=(ms:number)=>new Date(ms+28800000).toISOString().slice(0,19).replace('T',' ');
  const d=a.site==='cn'?await rpc(origins.cn+'/v2/billing/meter/get-user-resource',route,
    {PageNumber:1,PageSize:100,ProductCode:'p_tcaca',Status:[0,3],PackageEndTimeRangeBegin:wall(Date.now()),
      PackageEndTimeRangeEnd:wall(Date.now()+101*365*86400000)},a.token,'',false,'resourceCn'):
    await rpc(origins[a.site]+'/billing/meter/get-user-resource-summary',route,{},a.token,'',false,'resourceSummary');
  const list=a.site==='cn'?d.Response?.Data?.Accounts:d.Packages??d.Response?.Data?.Packages;
  const result=buddyBalance(a.site==='cn',a.credits,list,workbuddyBalance);
  if('error' in result){
    const message={missing:'No WorkBuddy balance reported.',incomplete:'Incomplete balance.',invalid:'Invalid balance.'};
    throw new GatewayError(message[result.error],502);
  }
  if(a.credits!==null&&result.delta!==null){
    a.history.unshift({time:new Date().toISOString(),before:a.credits,after:result.credits,delta:result.delta});
    a.history=a.history.slice(0,100);
  }
  a.credits=result.credits;a.total=result.total;a.checked=Date.now();persist();
}
function account(a:BuddyAccount): import('../../../shared/contracts/workbuddy').WorkbuddyAccount{
  return {uid:a.uid,name:a.name,group:a.group,remark:a.remark,region:region(a)==='cn'?'CN':'Global',
    paused:a.paused,disabled:a.disabled,active:active.get(a)||0,credits:a.credits,total:a.total};
}
export type WorkbuddyAccount=ReturnType<typeof account>;
export async function workbuddyAccounts(p:Provider,b:any){
  const store=pool();
  switch(b.action){
    case 'list':return {accounts:store.accounts.map(account)};
    case 'login':{
      const site=b.site as Site;
      if(!Object.hasOwn(origins,site))throw invalid();
      const route=routeForProvider(p,'',true).id;
      expireLogins();
      if(sessions.size>=20)throw new GatewayError('Too many pending sign-ins. Wait five minutes.',429);
      const d=await rpc(authOrigin(site)+'/v2/plugin/auth/state?platform='+(site==='cn'?'workbuddy':'workbuddy-ai'),route,{},'','',false,'authState');
      const url=URL.parse(d.authUrl);
      if(!url||url.protocol!=='https:'||url.username||url.password||!/(^|\.)(codebuddy\.cn|codebuddy\.ai|workbuddy\.ai|workbuddy\.cn|tencent\.com)$/.test(url.hostname)
        ||!d.state||typeof d.state!=='string')throw new GatewayError('Unexpected WorkBuddy sign-in link.',502);
      const id=crypto.randomUUID();
      sessions.set(id,{state:d.state,site,route,expires:Date.now()+300000,busy:false});
      setTimeout(expireLogins,300001).unref();
      return {url:url.href,state:id};
    }
    case 'cancel':sessions.delete(b.state);return {ok:true};
    case 'poll':{
      const s=sessions.get(b.state);
      if(!s||s.expires<Date.now())throw new GatewayError('Sign-in expired. Start again.',400);
      if(s.busy)return {done:false};
      if(routeForProvider(p,'',true).id!==s.route&&(!p.routes?.ids.includes(s.route)||p.routes.paused?.includes(s.route)))throw new GatewayError('Sign-in route paused.',503);
      s.busy=true;
      try{
        const base=authOrigin(s.site)+'/v2/plugin/',query='?state='+encodeURIComponent(s.state);
        s.token??=await rpc(base+'auth/token'+query,s.route,undefined,'','',true,'authToken');
        if(!s.token?.accessToken)return {done:false};
        const d=await rpc(base+'login/account'+query,s.route,undefined,s.token.accessToken,'',true,'loginAccount');
        if(!d)return {done:false};
        if(sessions.get(b.state)!==s||s.expires<=Date.now()||pool()!==store)throw new GatewayError('Sign-in cancelled.',409);
        if(typeof d.uid!=='string'||!d.uid||d.uid.length>200)throw new GatewayError('Invalid WorkBuddy identity.',502);
        const uid=(s.site==='cn'?'cn:':'global:')+d.uid;
        const old=store.accounts.find(a=>a.uid===uid);
        const a:BuddyAccount={group:'',remark:'',paused:false,credits:null,total:null,history:[],...old,uid,
          name:typeof d.nickname==='string'&&d.nickname?d.nickname:uid,site:s.site,disabled:false,...tokens(s.token)};
        if(old)store.accounts[store.accounts.indexOf(old)]=a;else store.accounts.push(a);
        persist();sessions.delete(b.state);
        await balance(a,s.route).catch(()=>{});
        return {done:true};
      }finally{s.busy=false;}
    }
    case 'schedule':return {strategy:store.strategy};
    case 'saveSchedule':{
      const decision=validateWorkbuddySchedule(String(b.strategy??''),String(b.previous??''),store.strategy,workbuddyPolicy);
      if(!decision.ok){
        if(decision.status===409)throw new GatewayError('Scheduling changed. Reopen scheduling.',409);
        throw invalid();
      }
      store.strategy=decision.strategy!;persist();return {strategy:store.strategy};
    }
  }
  const a=store.accounts.find(x=>x.uid===b.uid);
  if(!a)throw invalid();
  switch(b.action){
    case 'history':return {entries:a.history};
    case 'balance':await balance(a,routeForProvider(p,'',true).id);break;
    case 'group':case 'remark':
      if(typeof b.value!=='string'||b.value.length>256)throw invalid();
      if(b.action==='group')a.group=b.value.trim();else a.remark=b.value.trim();break;
    case 'pause':case 'resume':a.paused=b.action==='pause';break;
    case 'remove':store.accounts.splice(store.accounts.indexOf(a),1);break;
    default:throw invalid();
  }
  persist();return {ok:true};
}
