import {useRef,useState} from 'react';
import {AlertCircle,Loader2,RefreshCw,RotateCw,Zap} from 'lucide-react';
import {api} from '../api';
import {Badge,Button,Select,Toggle,usePoll} from '../ui';
import type {Notice} from '../panels';

type TorPoolNode={id:string;circuitSeq:number;exitIp:string;subnet:string;loc:string;colo:string;role:string;latencyMs:number;verifiedAt:number;note:string;updatedAt:number};
type TorPoolPhase='idle'|'booting'|'probing'|'running'|'standby_full'|'sweeping'|'backoff';
type TorPoolStatus={enabled:boolean;installed:boolean;size:number;standbyTarget:number;running:boolean;phase:TorPoolPhase;
  probeModel:string;modelWarning:string;backoffUntil:number;backoffReason:string;
  triedCircuits:number;burnedSubnets:number;excludedExits:number;
  active:TorPoolNode|null;standby:TorPoolNode[];testing:TorPoolNode[];connecting:TorPoolNode[];recycling:TorPoolNode[];
  counts:{total:number;active:number;standby:number;testing:number;connecting:number;recycling:number};
  rotations:number;recovered:number;lastAction:string;lastError:string};

const age=(ts:number)=>{if(!ts)return '';const s=Math.max(0,Math.round((Date.now()-ts)/1000));if(s<60)return `${s}s ago`;const m=Math.round(s/60);return m<60?`${m}m ago`:`${Math.round(m/60)}h ago`;};
const secsLeft=(until:number)=>until?Math.max(0,Math.ceil((until-Date.now())/1000)):0;

export function TorOpenCodePool({notice,onChanged}:{notice:Notice;onChanged:()=>void}){
  const {data:p,reload}=usePoll<TorPoolStatus>('/admin/tor/opencode-pool/status',3000);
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
    :p.phase==='booting'?['cooldown','Booting Tor…']
    :p.phase==='probing'?['cooldown',`Testing ${p.counts.testing}`]
    :p.phase==='backoff'?['error',`Backoff · ${boSec}s`]
    :p.phase==='sweeping'?['cooldown',`Sweeping ${p.triedCircuits} tried`]
    :p.phase==='standby_full'?['healthy',`Standby full · ${p.counts.standby} waiting`]
    :p.active?['healthy',`1 active · ${p.counts.standby} waiting`]
    :['cooldown',`0 ready · ${p.excludedExits} excluded`];
  const bgNodes=[...p.testing,...p.connecting,...p.recycling];

  return <div className="ss-keys" style={{marginTop:14}}>
    <div className="psi-head">
      <div>
        <strong><Zap size={15}/> Multi-IP Tor Auto-Pool</strong>
        <small>Runs multiple isolated exit circuits over a single Tor daemon via SOCKS username isolation, skips burned /24 subnets, excludes spent exit nodes automatically, and backs off cleanly during outages.</small>
      </div>
      <Badge state={tone}>{label}</Badge>
    </div>
    <div style={{display:'flex',alignItems:'center',gap:12,flexWrap:'wrap',marginTop:10}}>
      <Toggle checked={p.enabled} onChange={enabled=>void post('toggle','/admin/tor/opencode-pool/toggle',{enabled,size:p.size,standbyTarget:p.standbyTarget},enabled?`Multi-IP Tor pool started (wave ${p.size}, bench ${p.standbyTarget})`:'Multi-IP Tor pool stopped')} label="Multi-IP Tor pool for OpenCode" detail="Uses one Tor daemon with parallel isolated circuits. Adjusting wave or bench updates live without dropping your active chat."/>
      <div style={{display:'flex',alignItems:'center',gap:8}}>
        <span className="subtle">Wave</span>
        <Select aria-label="Tor Auto-Pool circuit wave" value={String(p.size)} disabled={!!busy} onChange={v=>void post('size','/admin/tor/opencode-pool/toggle',{enabled:p.enabled,size:Number(v),standbyTarget:p.standbyTarget},p.running?`Tor wave updated live to ${v}`:`Tor wave set to ${v}`)}>
          {['8','12','16','20'].map(v=><option key={v} value={v}>{v} circuits</option>)}
        </Select>
      </div>
      <div style={{display:'flex',alignItems:'center',gap:8}}>
        <span className="subtle">Bench</span>
        <Select aria-label="Tor Auto-Pool waiting bench target" value={String(p.standbyTarget)} disabled={!!busy} onChange={v=>void post('bench','/admin/tor/opencode-pool/toggle',{enabled:p.enabled,size:p.size,standbyTarget:Number(v)},p.running?`Tor bench updated live to ${v}`:`Tor bench set to ${v}`)}>
          {['4','6','8','12'].map(v=><option key={v} value={v}>{v} standby</option>)}
        </Select>
      </div>
      {p.running&&p.phase!=='backoff'&&<Button disabled={!!busy||!p.counts.standby} onClick={()=>void post('rotate','/admin/tor/opencode-pool/rotate',{},'Switched to fastest waiting Tor circuit')}>{busy==='rotate'?<Loader2 size={14} className="spin"/>:<RefreshCw size={14}/>}Next working exit</Button>}
      {p.running&&p.phase==='backoff'&&<Button variant="primary" disabled={!!busy} onClick={()=>void post('retry','/admin/tor/opencode-pool/retry',{},'Retrying Tor canary check now')}>{busy==='retry'?<Loader2 size={14} className="spin"/>:<RefreshCw size={14}/>}Retry now</Button>}
      {p.running&&<Button disabled={!!busy} onClick={()=>void post('rescan','/admin/tor/opencode-pool/rescan',{},'Started fresh Tor circuit scan')}>{busy==='rescan'?<Loader2 size={14} className="spin"/>:<RotateCw size={14}/>}Fresh rescan</Button>}
    </div>
    {p.lastError&&<div className="error-banner" role="alert" style={{marginTop:10}}><AlertCircle size={15}/><span>{p.lastError}</span></div>}
    {p.running&&p.modelWarning&&<div className="error-banner" role="status" style={{marginTop:10}}><AlertCircle size={15}/><span>{p.modelWarning}</span></div>}
    {p.running&&p.phase==='backoff'&&<div className="error-banner" role="alert" style={{marginTop:10}}><AlertCircle size={15}/><span>{p.backoffReason||'Paused in backoff'} · retrying automatically with a 4-circuit canary in {boSec}s.</span></div>}
    {p.running&&<div style={{marginTop:12,display:'grid',gap:8}}>
      <small className="muted">
        {p.triedCircuits} circuits tried · {p.burnedSubnets} burned /24s · {p.excludedExits} excluded exits · Probe: <span className="mono">{p.probeModel}</span> · {p.recovered} recovered · {p.rotations} rotations
      </small>
      {p.lastAction&&<small className="subtle">{p.lastAction}</small>}
      {p.active&&<div className="psi-row pinned">
        <div className="psi-name"><strong>Tor circuit {p.active.id}</strong><small className="mono">{p.active.loc||'T1'}{p.active.colo?` · ${p.active.colo}`:''}{p.active.subnet?` · ${p.active.subnet}`:''}</small></div>
        <div className="psi-exit"><span className="mono">{p.active.exitIp||'-'}</span><small>{p.active.latencyMs?`${p.active.latencyMs} ms · `:''}{p.active.note}{p.active.verifiedAt?` · verified ${age(p.active.verifiedAt)}`:''}</small></div>
        <Badge state="healthy">Active</Badge>
      </div>}
      {p.standby.length>0&&<div style={{display:'grid',gap:4}}>
        <small className="subtle">Waiting bench ({p.standby.length}/{p.standbyTarget}, fastest first)</small>
        <div style={{display:'flex',flexWrap:'wrap',gap:6}}>{p.standby.map(n=><span key={n.id} className="mono" style={{fontSize:12,padding:'3px 8px',borderRadius:6,border:'1px solid var(--line)',background:'var(--panel-2)'}} title={`${n.id} · ${n.exitIp}${n.subnet?` (${n.subnet})`:''} · ${n.latencyMs} ms · verified ${age(n.verifiedAt)}`}>{n.id} · {n.exitIp} · {n.latencyMs}ms{n.verifiedAt?` · ${age(n.verifiedAt)}`:''}</span>)}</div>
      </div>}
      {bgNodes.length>0&&!(p.phase==='standby_full'&&p.counts.recycling===0)&&<div style={{display:'grid',gap:4}}>
        <small className="subtle">Background ({p.connecting.length} connecting · {p.testing.length} testing · {p.recycling.length} recycling)</small>
        <div style={{display:'grid',gap:4,maxHeight:180,overflowY:'auto'}}>{bgNodes.slice(0,12).map(n=><div key={n.id} style={{display:'flex',justifyContent:'space-between',gap:8,fontSize:12,padding:'3px 8px',borderRadius:6,border:'1px solid var(--line)'}}><span className="mono">{n.id} {n.exitIp||''}</span><span className="muted">{n.note||n.role}</span></div>)}</div>
      </div>}
    </div>}
  </div>;
}
