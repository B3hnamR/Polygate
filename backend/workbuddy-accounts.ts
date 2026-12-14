import type {Provider} from './types';
import {GatewayError} from './queue';
import {routeForProvider} from './transport';
import {panelRead} from './workbuddy';

const label=(s:unknown)=>typeof s==='string'?s.slice(0,256):'';
const number=(n:unknown)=>typeof n==='number'&&Number.isFinite(n)?n:null;
const validId=(id:unknown):id is string=>typeof id==='string'&&/^[\w@:+.-]{1,200}$/.test(id)&&id!=='.'&&id!=='..';
function account(a:any){
  if(!validId(a?.uid))throw new GatewayError('Unexpected WorkBuddy account ID.',502);
  return {uid:a.uid,name:label(a.nickname)||a.uid,group:label(a.group),remark:label(a.remark),
    region:a.realm==='global'?'Global':'CN',paused:a.paused===true,disabled:a.disabled===true,
    capped:a.daily_credit_capped===true,cooling:a.cooling===true,active:number(a.in_flight)??0,credits:number(a.credits),total:number(a.credits_total)};
}
export type WorkbuddyAccount=ReturnType<typeof account>;
const strategies=['weighted','round_robin','sequential'];
const invalid=()=>new GatewayError('Invalid WorkBuddy account operation.',400);

export async function workbuddyAccounts(p:Provider,b:any){
  const route=routeForProvider(p,'',true).id;
  const call=async(path:string,body?:object)=>{
    const {data}=await panelRead(p,'/panel/api/'+path,route,body);
    if(!data||data.ok===false)throw new GatewayError('WorkBuddy could not complete this action.',502);
    return data;
  };
  switch(b.action){
    case 'list':{
      const data=await call('overview');
      if(!Array.isArray(data.accounts??[])||!('accounts' in data))throw new GatewayError('Account list unavailable.',502);
      return {accounts:(data.accounts??[]).map(account)};
    }
    case 'login':{
      if(!['cn','intl','workbuddy'].includes(b.site))throw invalid();
      const d=await call('login/start',{site:b.site});
      let url:URL;
      try{url=new URL(d.url);}catch{throw invalid();}
      if(!d.state||typeof d.state!=='string'||d.state.length>2048||url.protocol!=='https:'||url.username||url.password||
          !/(^|\.)(codebuddy\.cn|codebuddy\.ai|workbuddy\.ai|tencent\.com)$/.test(url.hostname))
        throw new GatewayError('Unexpected WorkBuddy sign-in link.',502);
      return {url:url.href,state:d.state};
    }
    case 'poll':{
      if(!b.state||typeof b.state!=='string'||b.state.length>2048)throw invalid();
      const d=await call('login/poll?state='+encodeURIComponent(b.state));
      if(d.fatal||typeof d.done!=='boolean')throw new GatewayError('Sign-in failed. Start again.',502);
      return {done:d.done};
    }
    case 'schedule':case 'saveSchedule':{
      // The panel accepts complete configurations only. Keep the document server-side.
      const d=await call('config');
      const pool=d.config?.pool;
      if(!pool||typeof pool!=='object'||Array.isArray(pool))throw new GatewayError('Scheduling unavailable.',502);
      const strategy=pool.selection_strategy||'weighted';
      if(!strategies.includes(strategy))throw new GatewayError('Unsupported scheduling strategy.',502);
      if(b.action==='schedule')return {strategy};
      if(!strategies.includes(b.strategy))throw invalid();
      if(b.previous!==strategy)throw new GatewayError('Scheduling changed. Reopen scheduling and try again.',409);
      if(d.environment_managed_fields?.includes('pool.selection_strategy'))throw new GatewayError('Scheduling is controlled by the panel environment.',409);
      pool.selection_strategy=b.strategy;
      const saved=await call('config',d.config);
      return {strategy:b.strategy,restart:!!saved.restart_required?.length};
    }
  }
  if(!validId(b.uid))throw invalid();
  const id=encodeURIComponent(b.uid);
  if(b.action==='history'){
    const d=await call('credit_history?limit=100&uid='+id);
    if(!Array.isArray(d.entries))throw new GatewayError('Credit history unavailable.',502);
    return {entries:d.entries.filter((e:any)=>e?.uid===b.uid).slice(0,100).map((e:any)=>({
      time:label(e.time),before:number(e.before),after:number(e.after),delta:number(e.delta)
    }))};
  }
  const action=b.action;
  if(!['group','remark','pause','resume','balance'].includes(action))throw invalid();
  const body:Record<string,string>={};
  if(action==='group'||action==='remark'){
    if(typeof b.value!=='string'||b.value.length>256)throw invalid();
    body[action]=b.value.trim();
  }
  await call('accounts/'+id+'/'+action,body);
  return {ok:true};
}
