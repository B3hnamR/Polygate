import {useState,useEffect,useCallback} from 'react';
import {AlertCircle,Check,CheckCircle2,Copy,Download,Gift,KeyRound,Laptop,Loader2,Plus,RefreshCw,RotateCcw,ShieldAlert,Sparkles,Trash2} from 'lucide-react';
import {api} from './api';
import {useConfirm} from './confirm';
import {Badge,Button,Field,Select,when} from './ui';
import type {ZaiErrorEntry,ZaiModelCap,ZaiStrategy} from '../backend/types';

type Quota={remaining:number;total:number;used:number;resetsAt:number;startsAt?:number;pendingRemaining?:number;pendingTotal?:number;pendingStartsAt?:number};
type Account={
  id:string;email:string;name:string;enabled:boolean;addedAt:number;checkedAt:number;expiresAt:number;
  plans:{name:string;status:string;endsAt:number}[];quotas:Record<string,Quota>;
  exhausted:Record<string,number>;blocked:Record<string,{at:number;message:string}>;
  modelCaps?:Record<string,ZaiModelCap>;errorHistory?:ZaiErrorEntry[];
  source?:string;hasPlan?:boolean;hasPassword?:boolean;problem:string;active:boolean;
};
type PoolAvail={
  total:number;ready:number;withPlan?:number;cooling?:number;blocked?:number;
  exhausted?:number;inFlightTotal?:number;
  breaker?:{open:boolean;until:number;reason?:string;strikes?:number};
};
type List={active:string;poolMode?:'pool'|'single';strategy?:ZaiStrategy;accounts:Account[];pool?:PoolAvail;settings?:any};
type OAuthFlow={running:boolean;status:string;authorizeUrl?:string;error?:string};
type ZcodeAppInfo={detected:boolean;path?:string;count?:number};

const STRATEGY_LABELS:[ZaiStrategy,string][]=[
  ['drain_first','Drain nearest-reset / lowest first (recommended)'],
  ['quota_aware','Quota aware (most remaining tokens)'],
  ['least_in_flight','Least in-flight concurrency'],
  ['lru','Least recently used'],
  ['round_robin','Strict round-robin'],
];

const fmtTokens=(n:number)=>n>=1_000_000?`${(n/1_000_000).toFixed(1)}M`:n>=1_000?`${Math.round(n/1_000)}k`:String(Math.max(0,Math.round(n)));
const accountLabel=(a:Account)=>a.email||a.name||a.id.slice(0,8);

export function ZaiAccounts({enabled,onImported}:{enabled:boolean;onImported:()=>void}){
  const [list,setList]=useState<List|null>(null);
  const [text,setText]=useState('');
  const [bulk,setBulk]=useState(false);
  const [adding,setAdding]=useState(false);
  const [busy,setBusy]=useState('');
  const [error,setError]=useState('');
  const [copied,setCopied]=useState('');
  const [oauth,setOauth]=useState<OAuthFlow|null>(null);
  const [zcodeApp,setZcodeApp]=useState<ZcodeAppInfo|null>(null);
  const [openErrors,setOpenErrors]=useState<string>('');
  const {confirm,dialog}=useConfirm();

  const load=useCallback(()=>api('/admin/zai').then(d=>setList(d as List)).catch(e=>setError(e.message)),[]);
  useEffect(()=>{void load();void api('/admin/zai/zcode-status').then(d=>setZcodeApp(d as ZcodeAppInfo)).catch(()=>{});},[load]);

  useEffect(()=>{
    if(!oauth?.running)return;
    const t=setInterval(()=>{
      void api('/admin/zai/login/status').then((s:OAuthFlow)=>{
        setOauth(s);
        if(!s.running&&s.status==='succeeded'){void load();onImported();}
      }).catch(()=>{});
    },1800);
    return()=>clearInterval(t);
  },[oauth?.running,load,onImported]);

  async function run<T=any>(tag:string,fn:()=>Promise<T>){
    setBusy(tag);setError('');
    try{const res=await fn();if((res as any)?.accounts)setList(res as List);else await load();return res;}
    catch(e:any){setError(e.message||String(e));return null;}
    finally{setBusy('');}
  }

  async function submitImport(e:React.FormEvent){
    e.preventDefault();if(!text.trim())return;
    const endpoint=bulk||text.includes('\n')||text.trim().startsWith('[')?'/admin/zai/import-bulk':'/admin/zai/import';
    const r=await run('import',()=>api(endpoint,{text:text.trim()}));
    if(r){setText('');setAdding(false);onImported();}
  }

  async function copyShare(id:string){
    const r=await api('/admin/zai/export',{id});
    await navigator.clipboard.writeText(JSON.stringify(r,null,2)).catch(()=>{});
    setCopied(id);setTimeout(()=>setCopied(''),2500);
  }

  async function copyAllShares(){
    const r=await api('/admin/zai/export-all',{});
    await navigator.clipboard.writeText(JSON.stringify(r,null,2)).catch(()=>{});
    setCopied('all');setTimeout(()=>setCopied(''),2500);
  }

  async function copyPassword(id:string){
    await run('password:'+id,async()=>{
      const r=await api('/admin/zai/account/password',{id});
      await navigator.clipboard.writeText(r.password);
      setCopied('password:'+id);setTimeout(()=>setCopied(''),2500);
    });
  }

  async function startOAuth(){
    setError('');setBusy('oauth');
    try{const r=await api('/admin/zai/login/start',{});setOauth(r as OAuthFlow);}
    catch(e:any){setError(e.message||String(e));}
    finally{setBusy('');}
  }

  const poolMode=list?.poolMode||'pool';
  const strategy=list?.strategy||'drain_first';
  const avail=list?.pool;

  return <div className="zai-box">{dialog}
    {!list&&error&&<Button disabled={!!busy} onClick={()=>void run('load',()=>api('/admin/zai'))}>Try again</Button>}
    {list&&<>
      <div className="zai-pool-bar">
        <div className="zai-metrics">
          <span><strong>{avail?.ready??list.accounts.filter(a=>a.enabled&&!a.problem).length}</strong>/{list.accounts.length} ready</span>
          {avail?.withPlan!==undefined&&<span><strong>{avail.withPlan}</strong> with plan</span>}
          {!!avail?.cooling&&<span className="amber"><strong>{avail.cooling}</strong> cooling</span>}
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

      {avail?.breaker?.open&&<div className="dialog-note error" style={{margin:'8px 0'}}>
        <ShieldAlert size={16}/>
        <p style={{flex:1}}><strong>Edge circuit breaker open:</strong> {avail.breaker.reason||'Upstream WAF / edge block triggered'} (resets {when(avail.breaker.until)}).</p>
        <Button disabled={!!busy} onClick={()=>void run('brk',()=>api('/admin/zai/breaker/reset',{}))}>Reset Breaker</Button>
      </div>}

      <div className="zai-actions-bar">
        <Button variant="primary" disabled={!!busy||!!oauth?.running} onClick={()=>void startOAuth()}><KeyRound size={14}/>{oauth?.running?'Waiting for Sign-in…':'Sign in with Z.ai'}</Button>
        <Button disabled={!!busy} onClick={()=>{setBulk(false);setAdding(!adding);}}><Plus size={14}/>{adding?'Close':'Import Token / Bundle'}</Button>
        {zcodeApp?.detected&&<Button disabled={!!busy} onClick={()=>void run('app',()=>api('/admin/zai/import-app',{}))} title={zcodeApp.path}><Laptop size={14}/>Import ZCode App ({zcodeApp.count??0})</Button>}
        <Button disabled={!!busy||!list.accounts.length} onClick={()=>void run('refall',()=>api('/admin/zai/refresh-all',{}))}><RefreshCw size={14} className={busy==='refall'?'spin':''}/>Refresh Quotas</Button>
        <Button disabled={!!busy||!list.accounts.length} onClick={()=>void run('clmall',()=>api('/admin/zai/claims/start',{}))}><Gift size={14}/>Claim Pending</Button>
        <Button disabled={!!busy||!list.accounts.length} onClick={async()=>{if(await confirm('Remove confirmed suspended accounts and accounts with no remaining quota or pending refill? Their saved credentials will be removed.',{title:'Purge unusable accounts',confirm:'Purge'}))void run('purge',()=>api('/admin/zai/purge-drained',{includeDead:true}));}}><RotateCcw size={14}/>Purge Unusable</Button>
        <Button disabled={!!busy||!list.accounts.length} onClick={()=>void copyAllShares()}><Download size={14}/>{copied==='all'?'Copied All!':'Export All'}</Button>
      </div>

      {oauth&&(oauth.running||oauth.error||oauth.status==='succeeded')&&<div className={`dialog-note ${oauth.error?'error':oauth.status==='succeeded'?'good':'info'}`} style={{marginTop:8}}>
        {oauth.running?<Loader2 size={15} className="spin"/>:oauth.error?<AlertCircle size={15}/>:<CheckCircle2 size={15}/>}
        <div style={{flex:1}}>
          {oauth.running&&oauth.authorizeUrl?<>
            <p><strong>Complete sign-in in your browser:</strong> open the Z.ai authorization link below, approve, and Polygate will import the account automatically.</p>
            <div className="row-actions" style={{marginTop:6}}>
              <a className="button primary" href={oauth.authorizeUrl} target="_blank" rel="noreferrer noopener">Open Z.ai Sign-in</a>
              <Button onClick={()=>void api('/admin/zai/login/cancel',{}).then(()=>setOauth(null))}>Cancel</Button>
            </div>
          </>:<p>{oauth.error||(oauth.status==='succeeded'?'Signed in and imported Z.ai account cleanly.':'Processing OAuth flow…')}</p>}
        </div>
      </div>}

      {adding&&<form className="zai-import-form" onSubmit={e=>void submitImport(e)}>
        <Field label="Account Token, AutoZCoder Bundle, or Multi-Line Bulk Paste" hint="Accepts single JWT, JSON bundle (autozcoder-account), or newline-separated tokens / bundles.">
          <textarea rows={4} value={text} onChange={e=>setText(e.target.value)} placeholder='Paste JWT token, {"format":"autozcoder-account",...}, JSON array, or one token per line…' spellCheck={false}/>
        </Field>
        <div className="form-actions left">
          <Button type="submit" variant="primary" disabled={!!busy||!text.trim()}>{busy==='import'?'Importing…':'Import'}</Button>
          <Button onClick={()=>setAdding(false)}>Cancel</Button>
        </div>
      </form>}

      {error&&<div className="dialog-note error" style={{marginTop:8}}><AlertCircle size={15}/><p>{error}</p></div>}

      <div className="zai-cards">
        {list.accounts.length===0&&<p className="muted" style={{marginTop:8}}>{enabled?'No Z.ai accounts yet. Sign in with Z.ai, import from ZCode App, or run Auto Generate.':'Enable Z.ai and add accounts to serve GLM models.'}</p>}
        {list.accounts.map(a=>{
          const qEntries=Object.entries(a.quotas||{});
          const errCount=a.errorHistory?.length||0;
          return <div key={a.id} className={`zai-card ${a.active?'active':''} ${!a.enabled?'off':''}`}>
            <div className="zai-card-head">
              <div className="zai-id">
                <strong className="mono">{accountLabel(a)}</strong>
                <div className="zai-badges">
                  {a.source&&<span className="protocol">{a.source}</span>}
                  {a.hasPlan&&<Badge state="healthy">{a.plans?.find(p=>p.status==='active')?.name||'Plan active'}</Badge>}
                  {!a.enabled&&<Badge state="neutral">Paused</Badge>}
                  {a.problem&&<Badge state="error">{a.problem}</Badge>}
                  {poolMode==='single'&&a.active&&<Badge state="available">Active</Badge>}
                </div>
              </div>
              <div className="row-actions">
                {poolMode==='single'&&!a.active&&a.enabled&&<Button disabled={!!busy} onClick={()=>void run('act:'+a.id,()=>api('/admin/zai/account',{id:a.id,active:true}))}>Use</Button>}
                <Button disabled={!!busy} title="Check & claim billing/drop plans" onClick={()=>void run('clm:'+a.id,()=>api(`/admin/zai/accounts/${encodeURIComponent(a.id)}/claim-start`,{}))}><Sparkles size={13}/>Claim</Button>
                <Button disabled={!!busy} title="Refresh token quota" onClick={()=>void run('ref:'+a.id,()=>api('/admin/zai/refresh',{id:a.id}))}><RefreshCw size={13} className={busy==='ref:'+a.id?'spin':''}/></Button>
                <Button disabled={!!busy} title="Copy autozcoder-account share bundle" onClick={()=>void copyShare(a.id)}>{copied===a.id?<Check size={13}/>:<Copy size={13}/>}</Button>
                <Button disabled={!!busy||!a.hasPassword} title={a.hasPassword?'Copy saved signup password (gateway computer only)':'No signup password was saved'} onClick={()=>void copyPassword(a.id)}>{copied==='password:'+a.id?<Check size={13}/>:<KeyRound size={13}/>}</Button>
                <Button disabled={!!busy} onClick={()=>void run('tog:'+a.id,()=>api('/admin/zai/account',{id:a.id,enabled:!a.enabled}))}>{a.enabled?'Disable':'Enable'}</Button>
                <button className="icon-button danger" aria-label={`Remove ${accountLabel(a)}`} disabled={!!busy} onClick={async()=>{if(await confirm(<>Remove Z.ai account <strong>{accountLabel(a)}</strong>?</>,{title:'Remove account',confirm:'Remove'}))void run('rm:'+a.id,()=>api('/admin/zai/remove',{id:a.id}));}}><Trash2 size={14}/></button>
              </div>
            </div>

            {qEntries.length>0&&<div className="zai-quotas">
              {qEntries.map(([model,q])=>{
                const pct=q.total>0?Math.max(0,Math.min(100,Math.round((q.remaining/q.total)*100))):0;
                const cap=a.modelCaps?.[model];
                const blk=a.blocked?.[model];
                const capActive=cap&&cap.releaseAt>Date.now();
                return <div key={model} className="zai-quota-row">
                  <div className="zai-q-label">
                    <span className="mono">{model}</span>
                    <span className="mono muted">{fmtTokens(q.remaining)} / {fmtTokens(q.total)}{q.resetsAt>Date.now()?` · resets ${when(q.resetsAt)}`:''}</span>
                  </div>
                  <div className="zai-bar"><span style={{width:`${pct}%`}} className={capActive||blk?'warn':pct<15?'low':'ok'}/></div>
                  {(capActive||blk)&&<small className="amber">{blk?blk.message:cap?.message}</small>}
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
