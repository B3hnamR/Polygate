import {createHash,randomBytes,randomUUID} from 'node:crypto';
import type {Provider,QwenAccount} from '../../types';
import {QWEN_BASE,persist,settings} from '../../state';
import {networkFetch,routeForProvider} from '../../transport';
import {GatewayError} from '../../queue';
import {details,options,problem,saveOptions} from './options';
import {cancellable} from '../../cancel';

const client={client_id:'cc65e5fc-05bd-4f5d-a4e8-0df19aa3d75a',redirect_uri:'qwenwork://'};
const CLIENT_HEADERS={
  'x-qwenwork-version':'2.1.0',
  'x-qwenwork-release-version':'2.1.0-26120204',
  'x-qwenwork-build':'26120204',
  'x-qwenwork-platform':'win32',
  'x-qwenwork-arch':'x64',
  'x-qwenwork-channel':'stable',
  'x-qwenwork-app-mode':'standard',
  'user-agent':'node',
};
type PendingLogin={nonce:string;verifier:string;expires:number;busy:boolean;expected?:string;route:string;requireCredits?:boolean};
const pending=new Map<string,PendingLogin>();
const renewing=new WeakMap<QwenAccount,Promise<void>>();
const minting=new WeakMap<QwenAccount,Promise<NonNullable<QwenAccount['session']>>>();
export const qPool=()=>settings.qwenwork??={accounts:[],strategy:'failover'};
export const usable=(a:QwenAccount)=>!a.paused&&!a.disabled&&!a.exceeded&&a.credits!==0&&(a.cooldown||0)<=Date.now();
const bad=()=>new GatewayError('Invalid QwenWork account operation.',400);
const str=(v:unknown)=>typeof v==='string'?v.trim():'';
function expires(value:unknown,ttl:number){
  const n=typeof value==='number'?value:Date.parse(str(value));
  return n>0?(n<1e12?n*1000:n):Date.now()+ttl;
}
function identity(d:any){
  const token=str(d.device_token)||str(d.token);
  if(!token)throw new GatewayError('QwenWork did not issue an account token.',502);
  let claims:any={};
  try{claims=JSON.parse(Buffer.from(token.split('.')[1],'base64url').toString());}catch{}
  return {token,refresh:str(d.refresh_token),expires:expires(d.expires_at||claims?.exp,(Number(d.expires_in)||604800)*1000),
    uid:str(d.user_id)||str(claims?.user_id)||str(claims?.sub),name:str(d.user_name)||str(claims?.username)||str(claims?.email)};
}
async function request(path:string,route:string,token='',body?:object,extra:Record<string,string>={}){
  const polling=path.startsWith('/api/v1/deviceToken/poll?');
  let r:Response;
  try{
    r=await networkFetch(QWEN_BASE+path,{method:body?'POST':'GET',body:body?JSON.stringify(body):undefined,
      headers:{accept:'application/json','content-type':'application/json','x-request-id':randomUUID(),...CLIENT_HEADERS,
        ...(token?{authorization:'Bearer '+token}:{}),...extra},redirect:'error',signal:cancellable(20000)},route);
  }catch(e){if(e instanceof GatewayError)throw e;throw new GatewayError('Cannot reach QwenWork. Check the provider route.',502);}
  if(!r.ok){
    await r.body?.cancel();
    if(polling&&[404,502,503,504].includes(r.status))return {};
    throw new GatewayError('QwenWork returned HTTP '+r.status+'.',r.status);
  }
  return await r.json().catch(()=>{throw new GatewayError('Invalid QwenWork response.',502);}) as any;
}
async function authorize(a:QwenAccount,route:string){
  if(a.expires>Date.now()+60000)return;
  let flight=renewing.get(a);
  if(!flight){
    flight=(async()=>{
      try{
        if(!a.refresh)throw new GatewayError('Sign in to QwenWork again.',401);
        const d=identity(await request('/api/v1/deviceToken/refresh',route,'',{...client,refresh_token:a.refresh}));
        if(d.uid&&d.uid!==a.uid)throw new GatewayError('QwenWork account changed. Sign in again.',401);
        a.token=d.token;a.refresh=d.refresh||a.refresh;a.expires=d.expires;persist();
      }catch(e){
        if(e instanceof GatewayError&&[400,401,403].includes(e.status)){a.disabled=true;persist();}
        throw e;
      }
    })().finally(()=>renewing.delete(a));
    renewing.set(a,flight);
  }
  await flight;
}
export async function accountRead(a:QwenAccount,route:string,path:string,extra:Record<string,string>={}){
  await authorize(a,route);
  try{return await request(path,route,a.token,undefined,extra);}
  catch(e){
    if(!(e instanceof GatewayError)||e.status!==401)throw e;
    a.expires=0;await authorize(a,route);return request(path,route,a.token,undefined,extra);
  }
}
function validBase(s:string){
  const u=URL.parse(s);
  if(!u||u.protocol!=='https:'||!/^api\d*\.qwenwork\.ai$/.test(u.hostname)||u.username||u.password||u.port||u.pathname!=='/'||u.search||u.hash)
    throw new GatewayError('Unexpected QwenWork model endpoint.',502);
  return u.origin;
}
export function qSession(a:QwenAccount,route:string){
  const previous=minting.get(a);
  if(previous)return previous;
  const task=(async()=>{
    const old=a.session;
    if(old){
      validBase(old.base);
      if(old.expires>Date.now()+60000)return old;
      try{
        const r=await networkFetch(old.base+'/v1/access-tokens/exchange',{method:'POST',redirect:'error',signal:cancellable(15000),
          headers:{authorization:'Bearer '+old.access,'x-session-id':old.id,'content-type':'application/json',...CLIENT_HEADERS},
          body:JSON.stringify({ttl_ms:7200000})},route);
        if(r.ok){
          const d:any=await r.json();
          if(str(d.access_token)){
            a.session={...old,access:d.access_token,expires:expires(d.expires_at_ms||d.expires_at,7200000)};
            persist();return a.session;
          }
        }else{
          await r.body?.cancel();
        }
      }catch{}
    }
    const id=old?.id||randomUUID();
    await authorize(a,route);
    const mint=()=>request('/api/desktop-sessions',route,a.token,{session_id:id},{'x-qwenwork-user-id':a.uid});
    let d;
    try{d=await mint();}catch(e){
      if(!(e instanceof GatewayError)||e.status!==401)throw e;
      a.expires=0;await authorize(a,route);d=await mint();
    }
    if(!str(d.access_token))throw new GatewayError('QwenWork did not issue a model session.',502);
    a.session={id:str(d.session_id)||id,access:str(d.access_token),base:validBase(d.base_url||'https://api1.qwenwork.ai'),
      expires:expires(d.expires_at_ms,Number(d.ttl_ms)||7200000)};
    persist();return a.session;
  })().finally(()=>minting.delete(a));
  minting.set(a,task);return task;
}
async function quota(a:QwenAccount,route:string,save=true){
  const result=await accountRead(a,route,'/api/v1/adapter/user/account-context?include=user,plan,quota',{'user-agent':'qoderwork/2.1.0'});
  const data=result.data??result;
  a.plan=str(data.plan?.name);
  a.subscription={};
  for(const [key,value] of Object.entries(data.plan||{})){
    if(['name','pid','type','status','expires_at','start_at','end_at','renew_at','billing_cycle','auto_renew','tier'].includes(key)&&
      (typeof value==='number'||typeof value==='boolean'||typeof value==='string'))a.subscription[key]=value;
  }
  const remaining=data.quota?.remaining??data.quota?.available??(data.quota?.exceeded===true?0:null);
  if(remaining==null||!Number.isFinite(Number(remaining)))throw new GatewayError('QwenWork did not report remaining quota.',502);
  const n=Number(remaining);
  if(a.credits!==null&&a.credits!==n){
    a.history.unshift({time:new Date().toISOString(),before:a.credits,after:n,delta:n-a.credits});
    a.history=a.history.slice(0,100);
  }
  a.exceeded=data.quota?.exceeded===true||n<=0;
  a.credits=n;a.total=typeof data.quota.total==='number'?data.quota.total:null;a.checked=Date.now();if(save)persist();
}
async function readBalance(a:QwenAccount,route:string){
  const payload=await accountRead(a,route,'/api/v1/adapter/user/balance',{'user-agent':'qoderwork/2.1.0'});
  const data=payload.data??payload;
  const fields=Object.entries(data).filter(([k,v])=>['balance','available','remaining','credits','total','used'].includes(k)&&typeof v==='number'&&Number.isFinite(v));
  if(!fields.length)throw new GatewayError('QwenWork did not report a numeric balance.',502);
  a.balance=Object.fromEntries(fields) as Record<string,number>;a.balanceChecked=Date.now();persist();
  return {balance:a.balance};
}
const lastPoll=new WeakMap<QwenAccount,number>();
let refreshing=false;
export async function refreshQwen(){
  const p=settings.providers.find(p=>p.kind==='qwenwork'&&p.enabled);
  const minutes=options().refreshMinutes;
  if(!p||!settings.enabled||!minutes||refreshing)return;
  refreshing=true;
  try{
    for(const a of qPool().accounts){
      if(!p.enabled||!settings.enabled||!settings.providers.includes(p))break;
      if(a.paused||a.disabled||(a.cooldown||0)>Date.now()||Date.now()-(lastPoll.get(a)||0)<minutes*60000)continue;
      lastPoll.set(a,Date.now());
      for(const [label,fn] of [['Quota',quota],['Balance',readBalance]] as const){
        if(a.disabled||a.paused||!qPool().accounts.includes(a))break;
        try{await fn(a,routeForProvider(p,'',true).id);}
        catch(e){problem(a,label,e instanceof GatewayError?e.status:502);}
      }
    }
  }finally{refreshing=false;}
}
export function startLogin(p:Provider,expected?:string,routeId?:string,timeoutMs?:number,opts?:{requireCredits?:boolean}){
  const store=qPool();
  const route=routeId||routeForProvider(p,'',true).id;
  if(pending.size>=20)throw new GatewayError('Too many pending QwenWork logins.',429);
  if(expected&&!store.accounts.some(a=>a.uid===expected))throw bad();
  const verifier=randomBytes(48).toString('base64url'),nonce=randomUUID(),state=randomUUID();
  const challenge=createHash('sha256').update(verifier).digest('base64url');
  const callback=QWEN_BASE+'/device/selectAccounts?'+new URLSearchParams({...client,challenge,challenge_method:'S256',nonce,machine_id:randomUUID()});
  const timeout=timeoutMs??options().loginMinutes*60000;
  pending.set(state,{nonce,verifier,expires:Date.now()+timeout,busy:false,expected,route,requireCredits:opts?.requireCredits===true});
  setTimeout(()=>pending.delete(state),timeout).unref();
  return {state,timeout,url:QWEN_BASE+'/users/sign-in?'+new URLSearchParams({biz_variant:'qoderwork',oauth_callback:callback})};
}
export async function pollLogin(state:string):Promise<{done:boolean;uid?:string;name?:string;credits?:number|null;rejected?:boolean;reason?:string}>{
  const store=qPool();
  const s=pending.get(state);
  if(!s||s.expires<=Date.now())throw new GatewayError('Login expired. Start again.',400);
  if(s.busy)return {done:false};
  s.busy=true;
  try{
    const d=await request('/api/v1/deviceToken/poll?'+new URLSearchParams({nonce:s.nonce,verifier:s.verifier,challenge_method:'S256'}),s.route);
    if(!d.token&&!d.device_token)return {done:false};
    if(pending.get(state)!==s||qPool()!==store)throw bad();
    const login=identity(d);
    if(!login.uid||!/^[a-zA-Z0-9._:@+-]{1,200}$/.test(login.uid))throw new GatewayError('Missing QwenWork account identity.',502);
    if(s.expected&&login.uid!==s.expected){
      pending.delete(state);throw new GatewayError('The signed-in account does not match this profile. Choose the matching account in your browser.',409);
    }
    const old=store.accounts.find(a=>a.uid===login.uid);
    const a:QwenAccount={...old,...login,name:login.name||old?.name||login.uid,paused:old?.paused??false,disabled:false,
      group:old?.group||'',remark:old?.remark||'',credits:old?.credits??null,total:old?.total??null,history:old?.history||[]};
    if(s.requireCredits){
      const retryDelayMs=Number(process.env.POLYGATE_QWEN_SIGNUP_POLL_MS)>0?20:2000;
      let quotaOk=true;
      try{await quota(a,s.route,false);}catch{quotaOk=false;}
      if(!quotaOk||a.credits==null||a.credits<=0||a.exceeded===true){
        await new Promise(r=>setTimeout(r,retryDelayMs));
        quotaOk=true;
        try{await quota(a,s.route,false);}catch{quotaOk=false;}
      }
      pending.delete(state);
      if(!quotaOk||a.credits==null||a.credits<=0||a.exceeded===true){
        return {
          done:true,rejected:true,uid:a.uid,name:a.name,credits:a.credits??0,
          reason:a.credits===0||a.exceeded?'Skipped · 0 credits':'Skipped · credits unverified',
        };
      }
      const oldIdx=store.accounts.findIndex(x=>x.uid===login.uid);
      if(oldIdx>=0)store.accounts[oldIdx]=a;else store.accounts.push(a);
      persist();return {done:true,uid:a.uid,name:a.name,credits:a.credits};
    }
    const oldIdx=store.accounts.findIndex(x=>x.uid===login.uid);
    if(oldIdx>=0)store.accounts[oldIdx]=a;else store.accounts.push(a);
    pending.delete(state);persist();await quota(a,s.route).catch(()=>{});return {done:true,uid:a.uid,name:a.name,credits:a.credits};
  }finally{s.busy=false;}
}
export const cancelLogin=(state:string)=>{pending.delete(state);};
export async function qwenAccounts(p:Provider,b:any){
  const store=qPool();
  const route=()=>routeForProvider(p,'',true).id;
  switch(b.action){
    case 'settings':return options();
    case 'saveSettings':return saveOptions(b.options);
    case 'next':{
      const current=store.accounts.findIndex(a=>a.uid===(store.next||store.selected));
      const next=[...store.accounts.slice(current+1),...store.accounts.slice(0,current+1)].find(a=>usable(a)&&a!==store.accounts[current]);
      if(!next)throw new GatewayError('No other eligible account.',409);
      store.next=next.uid;store.selected=next.uid;persist();return {ok:true};
    }
    case 'list':return {
      strategy:store.strategy,
      selected:store.selected||'',
      accounts:store.accounts.map(a=>({uid:a.uid,name:a.name,group:a.group,remark:a.remark,region:a.plan||'—',
        paused:a.paused,disabled:a.disabled,credits:a.credits,total:a.total,cooldown:a.cooldown,
        expires:a.expires,hasSession:Boolean(a.session?.access&&a.session?.id),problems:(a.problems||[]).slice(0,5),
        selected:a.uid===store.selected,active:0,exceeded:a.exceeded,checked:a.checked,issues:a.problems?.length||0})),
    };
    case 'refreshAll':{
      const list=store.accounts.filter(a=>!a.disabled);
      let refreshed=0,failed=0,cursor=0;
      await Promise.all(Array.from({length:Math.min(4,list.length)},async()=>{
        while(cursor<list.length){
          const a=list[cursor++];
          try{await quota(a,route(),false);refreshed++;}
          catch(e){problem(a,'Quota',e instanceof GatewayError?e.status:502);failed++;}
        }
      }));
      persist();
      return {refreshed,failed,total:list.length};
    }
    case 'purgeUnusable':{
      let removed=0,unknownStateKept=0;
      const kept:QwenAccount[]=[];
      const reviewed=b.reviewed===undefined?null:new Set(Array.isArray(b.reviewed)?b.reviewed:[]);
      const removedUids=new Set<string>();
      for(const a of store.accounts){
        if((!reviewed||reviewed.has(a.uid))&&(a.disabled||a.exceeded||a.credits===0)){removed++;removedUids.add(a.uid);}
        else{if(a.credits===null)unknownStateKept++;kept.push(a);}
      }
      if(removed){
        store.accounts=kept;
        if(store.selected&&removedUids.has(store.selected))delete store.selected;
        if(store.next&&removedUids.has(store.next))delete store.next;
        persist();
      }
      return {removed,unknownStateKept};
    }
    case 'exportAll':return {
      format:'polygate-qwenwork-accounts',version:1,
      accounts:store.accounts.map(a=>({
        user_id:a.uid,user_name:a.name,email:a.remark,account_token:a.token,refresh_token:a.refresh,
        expires_at:a.expires,group:a.group,disabled:a.disabled,...(a.session?{session:a.session}:{}),
      })),
    };
    case 'import':{
      const text=typeof b.text==='string'?b.text.trim():'';
      if(!text)throw new GatewayError('Paste JSON account data to import.',400);
      let parsed:any;
      try{parsed=JSON.parse(text);}catch{throw new GatewayError('Invalid JSON payload.',400);}
      const rawList:any[]=Array.isArray(parsed)?parsed:Array.isArray(parsed?.accounts)?parsed.accounts:[parsed];
      let imported=0,updated=0,skipped=0;
      for(const item of rawList){
        if(!item||typeof item!=='object'){skipped++;continue;}
        const uid=str(item.user_id||item.uid);
        const token=str(item.account_token||item.token);
        if(!uid||!/^[a-zA-Z0-9._:@+-]{1,200}$/.test(uid)||!token){skipped++;continue;}
        const refresh=str(item.refresh_token||item.refresh);
        const expRaw=Number(item.expires_at||item.expires||0);
        const exp=expRaw>0?(expRaw<1e12?expRaw*1000:expRaw):Date.now()+7*86400_000;
        const rawSess=item.session;
        const sess=rawSess&&typeof rawSess==='object'&&str(rawSess.id||rawSess.session_id)&&str(rawSess.access||rawSess.access_token)&&str(rawSess.base||rawSess.base_url)
          ?{id:str(rawSess.id||rawSess.session_id),access:str(rawSess.access||rawSess.access_token),base:str(rawSess.base||rawSess.base_url).replace(/\/+$/,''),expires:expires(rawSess.expires||rawSess.expires_at,7200_000)}
          :undefined;
        const oldIdx=store.accounts.findIndex(a=>a.uid===uid);
        const old=oldIdx>=0?store.accounts[oldIdx]:undefined;
        const next:QwenAccount={
          ...(old||{}),uid,
          name:str(item.user_name||item.name)||old?.name||str(item.email||item.remark)||uid,
          token,refresh:refresh||old?.refresh||'',expires:exp,
          group:str(item.group)||old?.group||'',remark:old?.remark||str(item.email||item.remark),
          paused:old?.paused??false,disabled:Boolean(item.disabled),
          credits:old?.credits??null,total:old?.total??null,history:old?.history||[],
          ...((sess||old?.session)?{session:sess||old?.session}:{}),
        };
        delete next.problems;delete next.cooldown;delete next.failures;
        if(oldIdx>=0){store.accounts[oldIdx]=next;updated++;}else{store.accounts.push(next);imported++;}
      }
      if(!imported&&!updated)throw new GatewayError('No valid QwenWork accounts found in payload.',400);
      persist();
      return {imported,updated,skipped};
    }
    case 'login':return startLogin(p,b.uid);
    case 'cancel':cancelLogin(b.state);return {ok:true};
    case 'poll':{const r=await pollLogin(b.state);return {done:r.done};}
    case 'schedule':return {strategy:store.strategy};
    case 'saveSchedule':
      if(!['failover','round_robin'].includes(b.strategy))throw bad();
      if(store.strategy!==b.previous)throw new GatewayError('Scheduling changed. Reopen scheduling.',409);
      store.strategy=b.strategy;persist();return {strategy:b.strategy};
  }
  const a=store.accounts.find(x=>x.uid===b.uid);
  if(!a)throw bad();
  switch(b.action){
    case 'details':return details(a);
    case 'history':return {entries:a.history};
    case 'balance':await quota(a,route());break;
    case 'checkBalance':return readBalance(a,route());
    case 'pause':case 'resume':a.paused=b.action==='pause';break;
    case 'activate':if(!usable(a))throw bad();store.selected=a.uid;store.next=a.uid;break;
    case 'invalidate':delete a.session;break;
    case 'remove':store.accounts.splice(store.accounts.indexOf(a),1);if(store.selected===a.uid)delete store.selected;if(store.next===a.uid)delete store.next;break;
    case 'group':case 'remark':
      if(typeof b.value!=='string'||b.value.length>256)throw bad();
      if(b.action==='group')a.group=b.value.trim();else a.remark=b.value.trim();break;
    default:throw bad();
  }
  persist();return {ok:true};
}
