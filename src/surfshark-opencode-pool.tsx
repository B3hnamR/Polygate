import {useRef,useState} from 'react';
import {AlertCircle,Loader2,RefreshCw,Zap} from 'lucide-react';
import {api} from './api';
import {Badge,Button,Select,Toggle,usePoll} from './ui';
import type {Notice} from './panels';

type PoolNode={region:string;country:string;location:string;exitIp:string;port:number;role:string;latencyMs:number;attempts:number;sameIpCount:number;note:string;updatedAt:number};
type PoolStatus={enabled:boolean;installed:boolean;keysSaved:boolean;surfsharkEnabled:boolean;routeInUse:boolean;size:number;running:boolean;phase:'idle'|'connecting'|'probing'|'running';
  active:PoolNode|null;standby:PoolNode[];testing:PoolNode[];connecting:PoolNode[];recycling:PoolNode[];
  counts:{total:number;active:number;standby:number;testing:number;connecting:number;recycling:number};
  rotations:number;recovered:number;lastAction:string;lastError:string};

const place=(n:PoolNode)=>n.location&&n.location!==n.country?`${n.country} · ${n.location}`:n.country||n.region;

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
  const [tone,label]=!p.running?['neutral','Off']:p.phase==='connecting'?['cooldown',`Connecting ${p.counts.total}/${p.size}`]:p.phase==='probing'?['cooldown',`Testing ${p.counts.testing}`]:p.active?['healthy',`1 active · ${p.counts.standby} waiting`]:['cooldown',`0 ready · ${p.counts.recycling} recycling`];

  return <div className="ss-keys" style={{marginBottom:16}}>
    <div className="psi-head">
      <div>
        <strong><Zap size={15}/> OpenCode Auto-Pool</strong>
        <small>Automatically connects {p.size} random Surfshark locations, tests each on OpenCode Free, uses 1 working exit at a time with the rest waiting, and reconnects/rotates non-working nodes in the background.</small>
      </div>
      <Badge state={tone}>{label}</Badge>
    </div>
    <div style={{display:'flex',alignItems:'center',gap:12,flexWrap:'wrap',marginTop:10}}>
      <Toggle checked={p.enabled} onChange={enabled=>void post('toggle','/admin/surfshark/opencode-pool/toggle',{enabled,size:p.size},enabled?`OpenCode Auto-Pool started (${p.size} random regions)`:'OpenCode Auto-Pool stopped')} label="Auto-manage Surfshark pool for OpenCode" detail="Runs separately from manual Surfshark locations. When turned on, it keeps 1 verified exit in use and rotates automatically if it runs out."/>
      <div style={{display:'flex',alignItems:'center',gap:8}}>
        <span className="subtle">Pool size</span>
        <Select aria-label="OpenCode Auto-Pool size" value={String(p.size)} disabled={!!busy} onChange={v=>void post('size','/admin/surfshark/opencode-pool/toggle',{enabled:p.enabled,size:Number(v)},`Auto-Pool size set to ${v}`)}>
          {['10','15','20','25','30'].map(v=><option key={v} value={v}>{v} regions</option>)}
        </Select>
      </div>
      {p.running&&<Button disabled={!!busy||!p.counts.standby} onClick={()=>void post('rotate','/admin/surfshark/opencode-pool/rotate',{},'Switched to next working exit')}>{busy==='rotate'?<Loader2 size={14} className="spin"/>:<RefreshCw size={14}/>}Next working exit</Button>}
    </div>
    {p.lastError&&<div className="error-banner" role="alert" style={{marginTop:10}}><AlertCircle size={15}/><span>{p.lastError}</span></div>}
    {p.running&&<div style={{marginTop:12,display:'grid',gap:8}}>
      {p.lastAction&&<small className="muted">{p.lastAction} · {p.recovered} recovered · {p.rotations} rotations</small>}
      {p.active&&<div className="psi-row pinned">
        <div className="psi-name"><strong>{place(p.active)}</strong><small className="mono">{p.active.region} · in use</small></div>
        <div className="psi-exit"><span className="mono">{p.active.exitIp||'-'}</span><small>{p.active.latencyMs?`${p.active.latencyMs} ms · `:''}{p.active.note}</small></div>
        <Badge state="healthy">Active</Badge>
      </div>}
      {p.standby.length>0&&<div style={{display:'grid',gap:4}}>
        <small className="subtle">Waiting pool ({p.standby.length})</small>
        <div style={{display:'flex',flexWrap:'wrap',gap:6}}>{p.standby.map(n=><span key={n.region} className="mono" style={{fontSize:12,padding:'3px 8px',borderRadius:6,border:'1px solid var(--line)',background:'var(--panel-2)'}} title={`${place(n)} · ${n.exitIp} · ${n.latencyMs} ms`}>{n.region} · {n.exitIp} · {n.latencyMs}ms</span>)}</div>
      </div>}
      {(p.connecting.length>0||p.testing.length>0||p.recycling.length>0)&&<div style={{display:'grid',gap:4}}>
        <small className="subtle">Background ({p.connecting.length} connecting · {p.testing.length} testing · {p.recycling.length} reconnecting)</small>
        <div style={{display:'grid',gap:4,maxHeight:180,overflowY:'auto'}}>{[...p.testing,...p.connecting,...p.recycling].slice(0,12).map(n=><div key={n.region} style={{display:'flex',justifyContent:'space-between',gap:8,fontSize:12,padding:'3px 8px',borderRadius:6,border:'1px solid var(--line)'}}><span className="mono">{n.region} {n.exitIp||''}</span><span className="muted">{n.note||n.role}</span></div>)}</div>
      </div>}
    </div>}
  </div>;
}
