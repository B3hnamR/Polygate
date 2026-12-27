import {useRef,useState} from 'react';
import {AlertCircle,Loader2,RefreshCw,RotateCw,Zap} from 'lucide-react';
import {api} from '../api';
import {Badge,Button,Select,Toggle,usePoll} from '../ui';
import type {Notice} from '../panels';

type PoolNode={region:string;country:string;location:string;exitIp:string;subnet:string;port:number;role:string;latencyMs:number;verifiedAt:number;attempts:number;sameIpCount:number;note:string;updatedAt:number};
type PoolPhase='idle'|'connecting'|'probing'|'running'|'standby_full'|'sweeping'|'backoff';
type PoolStatus={enabled:boolean;installed:boolean;keysSaved:boolean;surfsharkEnabled:boolean;routeInUse:boolean;size:number;standbyTarget:number;running:boolean;phase:PoolPhase;
  probeModel:string;modelWarning:string;backoffUntil:number;backoffReason:string;
  deck:{total:number;tried:number;round:number;remaining:number};burnedSubnets:number;parked:number;
  active:PoolNode|null;standby:PoolNode[];testing:PoolNode[];connecting:PoolNode[];recycling:PoolNode[];
  counts:{total:number;active:number;standby:number;testing:number;connecting:number;recycling:number};
  rotations:number;recovered:number;lastAction:string;lastError:string};

const place=(n:PoolNode)=>n.location&&n.location!==n.country?`${n.country} · ${n.location}`:n.country||n.region;
const age=(ts:number)=>{if(!ts)return '';const s=Math.max(0,Math.round((Date.now()-ts)/1000));if(s<60)return `${s}s ago`;const m=Math.round(s/60);return m<60?`${m}m ago`:`${Math.round(m/60)}h ago`;};
const secsLeft=(until:number)=>until?Math.max(0,Math.ceil((until-Date.now())/1000)):0;

export function SurfsharkOpenCodePool({notice,onChanged}:{notice:Notice;onChanged:()=>void}){
  const {data:p,reload}=usePoll<PoolStatus>('/admin/surfshark/opencode-pool/status',3000);
  const [busy,setBusy]=useState('');
  const acting=useRef(false);

  async function post(name:string,path:string,body:unknown,done:string){
    if(acting.current)return;
    acting.current=true;setBusy(name);
    try{
      await api(path,body);
      if(done)notice(done);
      await reload();onChanged();
    }catch(e){
      notice(String((e as Error)?.message||e),'error');
      await reload();
    }finally{acting.current=false;setBusy('');}
  }

  if(!p)return null;
  const boSec=secsLeft(p.backoffUntil);
  const [tone,label]:[string,string]=!p.running?['neutral','Off']
    :p.phase==='connecting'?['cooldown',`Connecting ${p.counts.total}/${p.size}`]
    :p.phase==='probing'?['cooldown',`Testing ${p.counts.testing}`]
    :p.phase==='backoff'?['error',`Backoff · ${boSec}s`]
    :p.phase==='sweeping'?['cooldown',`Sweeping ${p.deck.tried}/${p.deck.total||'?'}`]
    :p.phase==='standby_full'?['healthy',`Standby full · ${p.counts.standby} waiting`]
    :p.active?['healthy',`1 active · ${p.counts.standby} waiting`]
    :['cooldown',`0 ready · ${p.counts.recycling} recycling`];
  const bgNodes=[...p.testing,...p.connecting,...p.recycling];

  return <div className="ss-keys" style={{marginBottom:16}}>
    <div className="psi-head">
      <div>
        <strong><Zap size={15}/> OpenCode Auto-Pool</strong>
        <small>Walks all Surfshark locations in a shuffled deck, keeps 1 lowest-latency exit in use with a warm waiting bench (skipping burned /24 subnets), parks unused tunnels when full, and backs off cleanly during outages.</small>
      </div>
      <Badge state={tone}>{label}</Badge>
    </div>
    <div style={{display:'flex',alignItems:'center',gap:12,flexWrap:'wrap',marginTop:10}}>
      <Toggle checked={p.enabled} onChange={enabled=>void post('toggle','/admin/surfshark/opencode-pool/toggle',{enabled,size:p.size,standbyTarget:p.standbyTarget},enabled?`OpenCode Auto-Pool started (wave ${p.size}, bench ${p.standbyTarget})`:'OpenCode Auto-Pool stopped')} label="Auto-manage Surfshark pool for OpenCode" detail="Runs separately from manual Surfshark locations. Adjusting wave or bench targets updates live without interrupting your active chat."/>
      <div style={{display:'flex',alignItems:'center',gap:8}}>
        <span className="subtle">Wave</span>
        <Select aria-label="OpenCode Auto-Pool size" value={String(p.size)} disabled={!!busy} onChange={v=>void post('size','/admin/surfshark/opencode-pool/toggle',{enabled:p.enabled,size:Number(v),standbyTarget:p.standbyTarget},p.running?`Wave size updated live to ${v}`:`Auto-Pool wave size set to ${v}`)}>
          {['10','15','20','25','30'].map(v=><option key={v} value={v}>{v} regions</option>)}
        </Select>
      </div>
      <div style={{display:'flex',alignItems:'center',gap:8}}>
        <span className="subtle">Bench</span>
        <Select aria-label="OpenCode Auto-Pool waiting bench target" value={String(p.standbyTarget)} disabled={!!busy} onChange={v=>void post('bench','/admin/surfshark/opencode-pool/toggle',{enabled:p.enabled,size:p.size,standbyTarget:Number(v)},p.running?`Waiting bench updated live to ${v}`:`Waiting bench target set to ${v}`)}>
          {['4','6','8','12'].map(v=><option key={v} value={v}>{v} standby</option>)}
        </Select>
      </div>
      {p.running&&p.phase!=='backoff'&&<Button disabled={!!busy||!p.counts.standby} onClick={()=>void post('rotate','/admin/surfshark/opencode-pool/rotate',{},'Switched to fastest waiting exit')}>{busy==='rotate'?<Loader2 size={14} className="spin"/>:<RefreshCw size={14}/>}Next working exit</Button>}
      {p.running&&p.phase==='backoff'&&<Button variant="primary" disabled={!!busy} onClick={()=>void post('retry','/admin/surfshark/opencode-pool/retry',{},'Retrying canary check now')}>{busy==='retry'?<Loader2 size={14} className="spin"/>:<RefreshCw size={14}/>}Retry now</Button>}
      {p.running&&<Button disabled={!!busy} onClick={()=>void post('rescan','/admin/surfshark/opencode-pool/rescan',{},'Started fresh deck rescan')}>{busy==='rescan'?<Loader2 size={14} className="spin"/>:<RotateCw size={14}/>}Fresh rescan</Button>}
    </div>
    {p.lastError&&<div className="error-banner" role="alert" style={{marginTop:10}}><AlertCircle size={15}/><span>{p.lastError}</span></div>}
    {p.running&&p.modelWarning&&<div className="error-banner" role="status" style={{marginTop:10}}><AlertCircle size={15}/><span>{p.modelWarning}</span></div>}
    {p.running&&p.phase==='backoff'&&<div className="error-banner" role="alert" style={{marginTop:10}}><AlertCircle size={15}/><span>{p.backoffReason||'Paused in backoff'} · retrying automatically with a 4-region canary in {boSec}s.</span></div>}
    {p.running&&<div style={{marginTop:12,display:'grid',gap:8}}>
      <small className="muted">
        {p.deck.total>0&&<>Tried {p.deck.tried}/{p.deck.total} regions (Round {p.deck.round}) · </>}
        {p.burnedSubnets} burned /24s · Probe: <span className="mono">{p.probeModel}</span> · {p.recovered} recovered · {p.rotations} rotations
        {p.parked>0&&<> · {p.parked} parked</>}
      </small>
      {p.lastAction&&<small className="subtle">{p.lastAction}</small>}
      {p.active&&<div className="psi-row pinned">
        <div className="psi-name"><strong>{place(p.active)}</strong><small className="mono">{p.active.region} · in use{p.active.subnet?` · ${p.active.subnet}`:''}</small></div>
        <div className="psi-exit"><span className="mono">{p.active.exitIp||'-'}</span><small>{p.active.latencyMs?`${p.active.latencyMs} ms · `:''}{p.active.note}{p.active.verifiedAt?` · verified ${age(p.active.verifiedAt)}`:''}</small></div>
        <Badge state="healthy">Active</Badge>
      </div>}
      {p.standby.length>0&&<div style={{display:'grid',gap:4}}>
        <small className="subtle">Waiting bench ({p.standby.length}/{p.standbyTarget}, fastest first)</small>
        <div style={{display:'flex',flexWrap:'wrap',gap:6}}>{p.standby.map(n=><span key={n.region} className="mono" style={{fontSize:12,padding:'3px 8px',borderRadius:6,border:'1px solid var(--line)',background:'var(--panel-2)'}} title={`${place(n)} · ${n.exitIp}${n.subnet?` (${n.subnet})`:''} · ${n.latencyMs} ms · verified ${age(n.verifiedAt)}`}>{n.region} · {n.exitIp} · {n.latencyMs}ms{n.verifiedAt?` · ${age(n.verifiedAt)}`:''}</span>)}</div>
      </div>}
      {bgNodes.length>0&&!(p.phase==='standby_full'&&p.counts.recycling===0)&&<div style={{display:'grid',gap:4}}>
        <small className="subtle">Background ({p.connecting.length} connecting · {p.testing.length} testing · {p.recycling.length} recycling)</small>
        <div style={{display:'grid',gap:4,maxHeight:180,overflowY:'auto'}}>{bgNodes.slice(0,12).map(n=><div key={n.region} style={{display:'flex',justifyContent:'space-between',gap:8,fontSize:12,padding:'3px 8px',borderRadius:6,border:'1px solid var(--line)'}}><span className="mono">{n.region} {n.exitIp||''}</span><span className="muted">{n.note||n.role}</span></div>)}</div>
      </div>}
    </div>}
  </div>;
}
