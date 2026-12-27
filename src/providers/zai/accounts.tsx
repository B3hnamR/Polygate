import {usePoolControls} from '../../pool-controls';
import {AccountSearch} from '../../account-search';
import {accountImportEndpoint} from '../../account-import';
import {useState,useEffect,useCallback,useRef} from 'react';
import {AlertCircle,Check,CheckCircle2,Copy,Download,Gift,KeyRound,Laptop,Loader2,Plus,RefreshCw,RotateCcw,Search,ShieldAlert,Sparkles,Trash2,Users} from 'lucide-react';
import {api} from '../../api';
import {useConfirm} from '../../confirm';
import {Badge,Button,Empty,Field,QuotaRing,Select,when} from '../../ui';
import type {ZaiErrorEntry,ZaiModelCap,ZaiStrategy} from '../../../shared/contracts/types';

type Quota={remaining:number;total:number;used:number;resetsAt:number;startsAt?:number;pendingRemaining?:number;pendingTotal?:number;pendingStartsAt?:number};
type Account={
  id:string;email:string;name:string;enabled:boolean;addedAt:number;checkedAt:number;expiresAt:number;
  plans:{name:string;planId?:string;status:string;startsAt?:number;endsAt:number}[];quotas:Record<string,Quota>;
  exhausted:Record<string,number>;blocked:Record<string,{at:number;message:string}>;
  modelCaps?:Record<string,ZaiModelCap>;errorHistory?:ZaiErrorEntry[];
  source?:string;hasPlan?:boolean;hasPassword?:boolean;problem:string;active:boolean;
  state?:'ready'|'cooling'|'exhausted'|'dead'|'paused';suspended?:boolean;deathReason?:string;
  quotaCheckError?:string;inFlight?:number;cooldownUntil?:number;suspendedUntil?:number;
};
type ModelSummary={
  model:string;totalAccounts:number;knownAccounts?:number;availableOn:number;cooling:number;capped:number;
  noEntitlement:number;noCredit:number;unavailable:number;knownRemaining:number;knownTotal:number;
  quotaEligibleEstimate:number;nextReleaseAt:number;
};
type PoolAvail={
  total:number;ready:number;cooling?:number;exhausted?:number;dead?:number;paused?:number;
  withPlan?:number;blocked?:number;quotaLimited?:number;inFlightTotal?:number;
  counts?:{total:number;ready:number;cooling:number;exhausted:number;dead:number};
  breaker?:{open:boolean;until:number;reason?:string;strikes?:number};
  models?:Record<string,ModelSummary>;
};
type List={active:string;poolMode?:'pool'|'single';strategy?:ZaiStrategy;accounts:Account[];pool?:PoolAvail;settings?:any};
type OAuthFlow={state:'idle'|'starting'|'awaiting_user'|'registering'|'done'|'cancelled'|'expired'|'error';verificationUrl?:string;email?:string;error?:string;expiresAt?:number};
type ZcodeAppInfo={detected?:boolean;loggedIn?:boolean;installed?:boolean;running?:boolean;path?:string;count?:number;detail?:string};

const isQuotaCap=(c?:ZaiModelCap)=>!!c&&(['WINDOW_CLOSED','MODEL_CAPPED','11113','1005','http_402','402'].includes(c.code)||/\bquota\b.*\b(exhausted|exceeded)\b/i.test(c.message||''));

const STRATEGY_LABELS:[ZaiStrategy,string][]=[
  ['drain_first','Drain nearest-reset / lowest first (recommended)'],
  ['quota_aware','Quota aware (most remaining tokens)'],
  ['least_in_flight','Least in-flight concurrency'],
  ['lru','Least recently used'],
  ['round_robin','Strict round-robin'],
];

const fmtTokens=(n:number)=>n>=1_000_000?`${(n/1_000_000).toFixed(1)}M`:n>=1_000?`${Math.round(n/1_000)}k`:String(Math.max(0,Math.round(n)));
const accountLabel=(a:Account)=>a.email||a.name||a.id.slice(0,8);
const oauthActive=(s?:OAuthFlow|null)=>!!s&&['starting','awaiting_user','registering'].includes(s.state);

function poolCount(avail:PoolAvail|undefined,key:'total'|'ready'|'cooling'|'exhausted'|'dead'):number{
  const c=avail?.counts?.[key];
  return typeof c==='number'?c:(typeof avail?.[key]==='number'?avail[key]!:0);
}

function accountStatusBadge(a:Account){
  if(a.suspended)return {state:'error',label:'Suspended'} as const;
  if(!a.enabled||a.state==='paused')return {state:'neutral',label:'Paused'} as const;
  if(a.state==='dead')return {state:'error',label:'Dead'} as const;
  if(a.state==='exhausted')return {state:'cooldown',label:'Exhausted'} as const;
  if(a.state==='cooling')return {state:'cooldown',label:'Cooling'} as const;
  if(a.checkedAt>0)return {state:'healthy',label:'Ready'} as const;
  return {state:'neutral',label:'Unchecked'} as const;
}

export function ZaiAccounts({enabled,onImported,onChanged}:{enabled:boolean;onImported:()=>void;onChanged?:()=>void}){
  const [list,setList]=useState<List|null>(null);
  const [text,setText]=useState('');
  const [bulk,setBulk]=useState(false);
  const [adding,setAdding]=useState(false);
  const [enabledOnly,setEnabledOnly]=useState(false);
  const [query,setQuery]=useState('');
  const [busy,setBusy]=useState('');
  const [error,setError]=useState('');
  const [note,setNote]=useState<{kind:'good'|'info';text:string}|null>(null);
  const [copied,setCopied]=useState('');
  const [oauth,setOauth]=useState<OAuthFlow|null>(null);
  const [zcodeApp,setZcodeApp]=useState<ZcodeAppInfo|null>(null);
  const [openErrors,setOpenErrors]=useState<string>('');
  const {confirm,dialog}=useConfirm();

  const load=useCallback(()=>api('/admin/zai').then(d=>{setList(d as List);setError('');}).catch(e=>setError(e.message)),[]);
  useEffect(()=>{void load();void api('/admin/zai/zcode-status').then(d=>setZcodeApp(d as ZcodeAppInfo)).catch(()=>{});},[load]);

  const onImportedRef=useRef(onImported);onImportedRef.current=onImported;
  const copiedTimer=useRef<ReturnType<typeof setTimeout>|null>(null);
  const markCopied=(tag:string)=>{
    setCopied(tag);
    if(copiedTimer.current)clearTimeout(copiedTimer.current);
    copiedTimer.current=setTimeout(()=>setCopied(''),2500);
  };
  useEffect(()=>()=>{if(copiedTimer.current)clearTimeout(copiedTimer.current);},[]);

  const isOAuthRunning=oauthActive(oauth);
  useEffect(()=>{
    if(!isOAuthRunning)return;
    const t=setInterval(()=>{
      void api('/admin/zai/login/status').then((s:OAuthFlow)=>{
        setOauth(s);
        if(s.state==='done'){void load();onImportedRef.current();}
      }).catch(()=>{});
    },1800);
    return()=>clearInterval(t);
  },[isOAuthRunning,load]);

  async function run<T=any>(tag:string,fn:()=>Promise<T>){
    setBusy(tag);setError('');setNote(null);
    try{const res=await fn();if((res as any)?.accounts)setList(res as List);else await load();return res;}
    catch(e:any){setError(e.message||String(e));return null;}
    finally{setBusy('');}
  }

  async function submitImport(e:React.FormEvent){
    e.preventDefault();if(!text.trim())return;
    const endpoint=accountImportEndpoint(text,bulk);
    const r=await run('import',()=>api(endpoint,{text:text.trim()}));
    if(r){
      setText('');setAdding(false);onImported();
      if(typeof r.imported==='number'){
        setNote({kind:'good',text:`Imported ${r.imported} new account(s), updated ${r.updated||0}${(r.failed?.length)?` (${r.failed.length} failed)`:''}.`});
      }else{
        setNote({kind:'good',text:r.updated?'Updated existing Z.ai account.':'Imported Z.ai account.'});
      }
    }
  }

  async function copyShare(id:string){
    try{
      const r=await api('/admin/zai/export',{id});
      await navigator.clipboard.writeText(JSON.stringify(r,null,2));
      markCopied(id);
    }catch(e:any){setError(e?.message||'Could not copy share bundle.');}
  }

  async function copyAllShares(){
    try{
      const r=await api('/admin/zai/export-all',{});
      await navigator.clipboard.writeText(JSON.stringify(r,null,2));
      markCopied('all');
    }catch(e:any){setError(e?.message||'Could not copy share bundles.');}
  }

  async function copyPassword(id:string){
    setBusy('password:'+id);setError('');setNote(null);
    try{
      const r=await api('/admin/zai/account/password',{id});
      await navigator.clipboard.writeText(r.password);
      markCopied('password:'+id);
    }catch(e:any){setError(e?.message||'Could not copy signup password.');}
    finally{setBusy('');}
  }

  async function startOAuth(){
    setError('');setNote(null);setBusy('oauth');
    try{const r=await api('/admin/zai/login/start',{});setOauth(r as OAuthFlow);}
    catch(e:any){setError(e.message||String(e));}
    finally{setBusy('');}
  }

  async function refreshAll(){
    const r=await run('refall',()=>api('/admin/zai/refresh-all',{}));
    if(r){
      onImported();
      setNote({
        kind:r.failed?'info':'good',
        text:!r.accounts?.length?'No enabled accounts to refresh.':r.failed?`Refreshed ${r.ok} account(s); ${r.failed} failed (last known values kept).`:`Refreshed quotas for ${r.ok} account(s).`,
      });
    }
  }

  async function purgeUnusable(){
    const candidates=(list?.accounts||[]).filter(a=>a.suspended||a.state==='dead'||a.state==='exhausted').map(a=>({id:a.id,name:accountLabel(a)}));
    if(!candidates.length){setNote({kind:'info',text:'No unusable accounts found.'});return;}
    if(!await confirm(<><p>Remove these accounts and their saved credentials? Accounts that recover before removal will be kept.</p>
      <ul>{candidates.map(a=><li key={a.id}>{a.name} · {a.id.slice(0,8)}</li>)}</ul></>,{title:'Review unusable accounts',confirm:'Remove reviewed'}))return;
    const reviewed=candidates.map(a=>a.id);
    const r=await run('purge',()=>api('/admin/zai/purge-drained',{includeDead:true,reviewed}));
    if(r){
      const removed=Number(r.removed??r.count??0);
      const kept=Number(r.unknownStateKept??0);
      if(removed>0){
        onImported();
        setNote({kind:'good',text:`Purged ${removed} unusable account${removed===1?'':'s'}${kept?` · ${kept} unchecked kept (click Refresh Quotas to inspect them)`:''}.`});
      }else{
        setNote({kind:'info',text:kept?`0 accounts purged · ${kept} account${kept===1?' is':'s are'} unchecked — click Refresh Quotas first so Polygate can verify their plan and quota state.`:'0 unusable accounts found to purge.'});
      }
    }
  }

  const poolMode=list?.poolMode||'pool';
  const strategy=list?.strategy||'drain_first';
  const avail=list?.pool;
  const readyCount=avail?poolCount(avail,'ready'):list?.accounts.filter(a=>a.enabled&&a.state!=='dead'&&a.state!=='exhausted'&&!a.problem).length??0;
  const coolingCount=poolCount(avail,'cooling');
  const exhaustedCount=poolCount(avail,'exhausted');
  const deadCount=poolCount(avail,'dead');
  const rawModels=avail?.models||{};
  const orderedModelIds=['GLM-5.3-Flash','GLM-5.4',...Object.keys(rawModels).filter(id=>id!=='GLM-5.3-Flash'&&id!=='GLM-5.4')];
  const modelTotals:ModelSummary[]=orderedModelIds.map(id=>rawModels[id]||{
    model:id,totalAccounts:list?.accounts.length??0,knownAccounts:0,availableOn:0,cooling:0,capped:0,
    noEntitlement:0,noCredit:0,unavailable:0,knownRemaining:0,knownTotal:0,quotaEligibleEstimate:0,nextReleaseAt:0,
  });
  const healthTools=usePoolControls('zai',load,onChanged);
  const qNorm=query.trim().toLowerCase();
  const filteredAccounts=(list?.accounts||[]).filter(a=>{
    if(enabledOnly&&!a.enabled)return false;
    if(!qNorm)return true;
    return [a.email,a.name,a.id,a.source,a.state,a.problem,a.deathReason].filter(Boolean).join(' ').toLowerCase().includes(qNorm);
  });

  return <div className="zai-box">{dialog}
    {!list&&error&&<div className="error-banner" role="alert" style={{marginBottom:12}}><AlertCircle size={15}/><span>{error}</span></div>}
    {!list&&error&&<Button disabled={!!busy} onClick={()=>void run('load',()=>api('/admin/zai'))}>Try again</Button>}
    {!list&&!error&&<div className="loading"><Loader2 className="spin"/> Loading Z.ai accounts…</div>}
    {list&&<>
      {list.accounts.length>0&&<><div className="zai-pool-bar">
        <div className="zai-metrics">
          {avail?.withPlan!==undefined&&<span><strong>{avail.withPlan}</strong> with plan</span>}
          {!!exhaustedCount&&<span className="amber"><strong>{exhaustedCount}</strong> exhausted</span>}
          {!!avail?.quotaLimited&&<span className="amber"><strong>{avail.quotaLimited}</strong> quota limited</span>}
          {!!avail?.blocked&&<span className="red"><strong>{avail.blocked}</strong> blocked</span>}
          {!!avail?.inFlightTotal&&<span><strong>{avail.inFlightTotal}</strong> in flight</span>}
        </div>
        <div className="zai-controls-row">
          <div className="seg compact" role="group" aria-label="Z.ai pool mode">
            <button type="button" className={poolMode==='pool'?'on':''} disabled={!!busy} onClick={()=>void run('mode',()=>api('/admin/zai/settings',{poolMode:'pool'}))}>Pool Auto-Rotation</button>
            <button type="button" className={poolMode==='single'?'on':''} disabled={!!busy} onClick={()=>void run('mode',()=>api('/admin/zai/settings',{poolMode:'single'}))}>Single Active</button>
          </div>
          {poolMode==='pool'&&<Select aria-label="Pool rotation strategy" value={strategy} onChange={v=>void run('strat',()=>api('/admin/zai/settings',{strategy:v}))}>{STRATEGY_LABELS.map(([id,lbl])=><option key={id} value={id}>{lbl}</option>)}</Select>}
        </div>
      </div>

      <div className="pool-kpi-grid">
        <div className="pool-kpi">
          <span className="pool-kpi-label">Accounts</span>
          <strong className="pool-kpi-value">{list.accounts.length}</strong>
        </div>
        <div className="pool-kpi">
          <span className="pool-kpi-label">Ready</span>
          <strong className={`pool-kpi-value ${readyCount>0?'good':''}`}>{readyCount}</strong>
        </div>
        <div className="pool-kpi">
          <span className="pool-kpi-label">Cooling</span>
          <strong className={`pool-kpi-value ${coolingCount>0?'amber':''}`}>{coolingCount}</strong>
        </div>
        <div className="pool-kpi">
          <span className="pool-kpi-label">Dead</span>
          <strong className={`pool-kpi-value ${deadCount>0?'red':''}`}>{deadCount}</strong>
        </div>
        <div className="pool-kpi">
          <span className="pool-kpi-label">Strategy</span>
          <strong className="pool-kpi-value compact mono" >{poolMode==='single'?'Single active':STRATEGY_LABELS.find(([id])=>id===strategy)?.[1]||'Automatic'}</strong>
        </div>
      </div>

      <div className="pool-quota-grid">
        {modelTotals.map(ms=>{
          const knownAccounts=ms.knownAccounts??ms.availableOn;
          const pct=ms.knownTotal>0?Math.max(0,Math.min(100,Math.round((ms.knownRemaining/ms.knownTotal)*100))):0;
          const tone:'ok'|'low'|'warn'=pct===0?'warn':pct<=15?'low':'ok';
          return <div key={ms.model} className="pool-quota-card">
            <div className="pool-quota-head">
              <div>
                <span className="pool-kpi-label">{ms.model.toUpperCase()} TOKENS REMAINING</span>
                <strong className="pool-quota-value">{Math.max(0,Math.round(ms.knownRemaining)).toLocaleString()}</strong>
              </div>
              {ms.knownTotal>0&&<div className="pool-quota-meter">
                <QuotaRing pct={pct} tone={tone} size={36} label={`${ms.model} ${pct}% remaining`}/>
                <span className={`quota-pct ${tone}`}>{pct}%</span>
              </div>}
            </div>
            <span className="pool-quota-sub">
              {knownAccounts}/{ms.totalAccounts} accounts with known quota | {Math.max(0,Math.round(ms.quotaEligibleEstimate)).toLocaleString()} quota-eligible estimate
              {ms.nextReleaseAt>Date.now()?` · next reset ${when(ms.nextReleaseAt)}`:''}
            </span>
          </div>;
        })}
      </div>

      </>}
      {avail?.breaker?.open&&<div className="dialog-note error">
        <ShieldAlert size={16}/>
        <p style={{flex:1}}><strong>Edge circuit breaker open:</strong> {avail.breaker.reason||'Upstream WAF / edge block triggered'} (resets {when(avail.breaker.until)}).</p>
        <Button disabled={!!busy} onClick={()=>void run('brk',()=>api('/admin/zai/breaker/reset',{}))}>Reset Breaker</Button>
      </div>}

      <div className="zai-actions-bar">
        <Button variant="primary" disabled={!!busy||isOAuthRunning} onClick={()=>void startOAuth()}><KeyRound size={14}/>{isOAuthRunning?'Waiting for Sign-in…':'Sign in with Z.ai'}</Button>
        <Button disabled={!!busy} onClick={()=>{setBulk(false);setAdding(!adding);}}><Plus size={14}/>{adding?'Close':'Import Token / Bundle'}</Button>
        {(zcodeApp?.detected||zcodeApp?.loggedIn)&&<Button disabled={!!busy} onClick={()=>void run('app',()=>api('/admin/zai/import-app',{}))} title={zcodeApp.path}><Laptop size={14}/>Import ZCode App ({zcodeApp.count??0})</Button>}
        {list.accounts.length>0&&<><Button disabled={!!busy||!list.accounts.length} onClick={()=>void refreshAll()}><RefreshCw size={14} className={busy==='refall'?'spin':''}/>Refresh Quotas</Button>
        <Button disabled={!!busy||!list.accounts.length} onClick={()=>void run('clmall',()=>api('/admin/zai/claims/start',{}))}><Gift size={14}/>Claim Pending</Button>
        <Button disabled={!!busy||!list.accounts.length} onClick={()=>void purgeUnusable()}><RotateCcw size={14}/>Review unusable</Button>
        <Button disabled={!!busy||!list.accounts.length} onClick={()=>void copyAllShares()}><Download size={14}/>{copied==='all'?'Copied All!':'Export All'}</Button></>}
      </div>

      {healthTools.controls(filteredAccounts)}
      <AccountSearch provider="Z.ai" total={list.accounts.length} count={healthTools.apply(filteredAccounts).length} query={query} setQuery={setQuery} enabledOnly={enabledOnly} setEnabledOnly={setEnabledOnly}/>
      {oauth&&oauth.state!=='idle'&&(isOAuthRunning||oauth.error||oauth.state==='done')&&<div className={`dialog-note ${oauth.error?'error':oauth.state==='done'?'good':'info'}`}>
        {isOAuthRunning?<Loader2 size={15} className="spin"/>:oauth.error?<AlertCircle size={15}/>:<CheckCircle2 size={15}/>}
        <div style={{flex:1}}>
          {isOAuthRunning&&oauth.verificationUrl?<>
            <p><strong>Complete sign-in in your browser:</strong> open the Z.ai authorization link below, approve, and Polygate will import the account automatically.</p>
            <div className="row-actions" style={{marginTop:6}}>
              <a className="button primary" href={oauth.verificationUrl} target="_blank" rel="noreferrer noopener">Open Z.ai Sign-in</a>
              <Button onClick={()=>void api('/admin/zai/login/cancel',{}).then(()=>setOauth(null)).catch((e:any)=>setError(e?.message||String(e)))}>Cancel</Button>
            </div>
          </>:<p>{oauth.error||(oauth.state==='done'?`Signed in and imported ${oauth.email||'Z.ai account'} cleanly.`:'Processing OAuth flow…')}</p>}
        </div>
      </div>}

      {adding&&<form className="zai-import-form" onSubmit={e=>void submitImport(e)}>
        <Field label="Account Token, AutoZCoder Bundle / Snapshot, or Multi-Line Bulk Paste" hint="Accepts single JWT, JSON bundle (autozcoder-account), AutoZCoder .txt snapshot(s), or newline-separated tokens / bundles.">
          <textarea rows={4} value={text} onChange={e=>setText(e.target.value)} placeholder='Paste JWT token, {"format":"autozcoder-account",...}, AutoZCoder .txt snapshot, or one token per line…' spellCheck={false}/>
        </Field>
        <div className="form-actions left">
          <Button type="submit" variant="primary" disabled={!!busy||!text.trim()}>{busy==='import'?'Importing…':'Import'}</Button>
          <Button onClick={()=>setAdding(false)}>Cancel</Button>
        </div>
      </form>}

      {note&&<div className={`dialog-note ${note.kind}`} role="status">
        {note.kind==='good'?<CheckCircle2 size={15}/>:<AlertCircle size={15}/>}
        <p>{note.text}</p>
      </div>}

      {error&&<div className="dialog-note error"><AlertCircle size={15}/><p>{error}</p></div>}

      <div className="zai-cards">
        {list.accounts.length===0&&<Empty icon={Users} title="No Z.ai accounts yet">{enabled?'Sign in with Z.ai, import from the ZCode App, or run Auto Generate to add accounts.':'Enable Z.ai and add accounts to serve GLM models.'}</Empty>}
        {list.accounts.length>0&&filteredAccounts.length===0&&<p className="muted" style={{marginTop:8}}>No matching accounts.</p>}
        {healthTools.apply(filteredAccounts).map(a=>{
          const qEntries=Object.entries(a.quotas||{});
          const errCount=a.errorHistory?.length||0;
          const badge=accountStatusBadge(a);
          const now=Date.now();
          const activePlan=a.plans?.find(p=>p.status==='active'&&(!p.endsAt||p.endsAt>now));
          const tokenExpired=!!a.expiresAt&&a.expiresAt<=now;
          const hasActiveBlockCap=Object.values(a.modelCaps||{}).some(c=>c.releaseAt>now&&!isQuotaCap(c));
          const hasRecoverableIssue=(!!a.problem&&!a.suspended)||Object.keys(a.blocked||{}).length>0||hasActiveBlockCap;
          const isDead=a.state==='dead'||a.suspended;

          return <div key={a.id} className={`zai-card ${a.active?'active':''} ${!a.enabled?'off':''} ${isDead?'dead':''}`}>
            <div className="zai-card-head">
              <div className="zai-id">
                <strong className="mono">{accountLabel(a)}</strong>
                <div className="zai-badges">
                  {a.source&&<span className="protocol">{a.source}</span>}
                  <Badge state={badge.state}>{badge.label}</Badge>
                  {a.hasPlan===true&&<Badge state="healthy">{activePlan?.name||'Plan active'}</Badge>}
                  {a.hasPlan===false&&<Badge state="error">No active plan</Badge>}
                  {tokenExpired&&<Badge state="error">Token expired</Badge>}
                  {poolMode==='single'&&a.active&&<Badge state="available">Active</Badge>}
                </div>
              </div>
              <div className="row-actions">
                {poolMode==='single'&&!a.active&&a.enabled&&!isDead&&<Button disabled={!!busy} onClick={()=>void run('act:'+a.id,()=>api('/admin/zai/account',{id:a.id,active:true}))}>Use</Button>}
                {hasRecoverableIssue&&<Button disabled={!!busy} title="Clear recorded problem and model caps" onClick={()=>void run('clr:'+a.id,()=>api('/admin/zai/account',{id:a.id,clearProblem:true,clearBlock:true}))}>Clear</Button>}
                <Button disabled={!!busy} title="Check & claim billing/drop plans" onClick={()=>void run('clm:'+a.id,()=>api(`/admin/zai/accounts/${encodeURIComponent(a.id)}/claim-start`,{}))}><Sparkles size={13}/>Claim</Button>
                <Button disabled={!!busy} aria-label={`Refresh quota for ${accountLabel(a)}`} title="Refresh token quota" onClick={()=>void run('ref:'+a.id,()=>api('/admin/zai/refresh',{id:a.id}))}><RefreshCw size={13} className={busy==='ref:'+a.id?'spin':''}/></Button>
                <Button disabled={!!busy} aria-label={`Copy share bundle for ${accountLabel(a)}`} title="Copy autozcoder-account share bundle" onClick={()=>void copyShare(a.id)}>{copied===a.id?<Check size={13}/>:<Copy size={13}/>}</Button>
                <Button disabled={!!busy||!a.hasPassword} aria-label={`Copy saved password for ${accountLabel(a)}`} title={a.hasPassword?'Copy saved signup password (gateway computer only)':'No signup password was saved'} onClick={()=>void copyPassword(a.id)}>{copied==='password:'+a.id?<Check size={13}/>:<KeyRound size={13}/>}</Button>
                <Button disabled={!!busy} onClick={()=>void run('tog:'+a.id,()=>api('/admin/zai/account',{id:a.id,enabled:!a.enabled})).then(r=>{if(r)onImported();})}>{a.enabled?'Pause':'Resume'}</Button>
                <button className="icon-button danger" aria-label={`Remove ${accountLabel(a)}`} disabled={!!busy} onClick={async()=>{if(await confirm(<>Remove Z.ai account <strong>{accountLabel(a)}</strong>?</>,{title:'Remove account',confirm:'Remove'}))void run('rm:'+a.id,()=>api('/admin/zai/remove',{id:a.id})).then(r=>{if(r)onImported();});}}><Trash2 size={14}/></button>
              </div>
            </div>

            <div className="provider-meta" style={{marginTop:6}}>
              <span>ID: <span className="mono">{a.id.slice(0,8)}</span></span>
              {activePlan?.endsAt?<span>Plan ends: {when(activePlan.endsAt)}</span>:null}
              <span>Token: {a.expiresAt?(tokenExpired?'Expired':when(a.expiresAt)):'No declared expiry'}</span>
              <span>Quota: {a.checkedAt?`Checked ${when(a.checkedAt)}`:'Awaiting quota check'}</span>
              {!!a.inFlight&&<span>{a.inFlight} in flight</span>}
              {!!a.cooldownUntil&&a.cooldownUntil>now&&<span className="amber">Cooling until {when(a.cooldownUntil)}</span>}
            </div>

            {(a.problem||a.quotaCheckError)&&<p className={`${isDead?'red':'amber'} text-xs`} style={{marginTop:6}}>
              {a.problem||a.quotaCheckError}
            </p>}

            {qEntries.length>0&&<div className="quota-strip">
              {qEntries.map(([model,q])=>{
                const pct=q.total>0?Math.max(0,Math.min(100,Math.round((q.remaining/q.total)*100))):0;
                const cap=a.modelCaps?.[model];
                const blk=a.blocked?.[model];
                const capActive=!!cap&&cap.releaseAt>now;
                const capIsQuota=capActive&&isQuotaCap(cap);
                const capIsBlock=capActive&&!capIsQuota;
                const hasPending=(q.pendingRemaining||0)>0&&(q.pendingStartsAt||0)>now;
                const tone:'ok'|'low'|'warn'=blk||capIsBlock?'warn':capIsQuota||pct<=15?'low':'ok';
                return <div key={model} className={`quota-tile ${tone}`}>
                  <QuotaRing pct={pct} tone={tone} size={28} label={`${model} ${pct}% remaining`}/>
                  <div className="quota-tile-main">
                    <div className="quota-tile-top">
                      <span className="mono quota-tile-name">{model}</span>
                      <span className="mono quota-tile-nums">
                        <strong>{fmtTokens(q.remaining)}</strong>
                        <span className="muted">/ {fmtTokens(q.total)}</span>
                        <span className={`quota-pct ${tone}`}>{pct}%</span>
                      </span>
                    </div>
                    {(q.resetsAt>now||hasPending||capActive||blk)&&<div className="quota-tile-sub muted">
                      {q.resetsAt>now&&<span>Resets {when(q.resetsAt)}</span>}
                      {hasPending&&<span>+{fmtTokens(q.pendingRemaining!)} opens {when(q.pendingStartsAt!)}</span>}
                      {(blk||capIsBlock)&&<span className="red">{blk?blk.message:cap?.message}</span>}
                      {capIsQuota&&<span className="amber">{cap?.message}</span>}
                    </div>}
                  </div>
                </div>;
              })}
            </div>}

            {errCount>0&&<div className="zai-err-foot">
              <button type="button" className="text-button" onClick={()=>setOpenErrors(openErrors===a.id?'':a.id)}>
                {openErrors===a.id?'Hide':'Show'} recent errors ({errCount})
              </button>
              {openErrors===a.id&&<ul className="zai-err-list">{a.errorHistory!.slice(0,5).map((er,idx)=><li key={idx} className="mono">{when(er.ts)} · {er.model} · HTTP {er.status}{er.code?` (${er.code})`:''}: {er.message}</li>)}</ul>}
            </div>}
          </div>;
        })}
      </div>
    </>}
  </div>;
}
