import {useState,useEffect} from 'react';
import {AlertCircle,Download,Flame,Info,Loader2,Lock,Network,Power,RefreshCw,Search,Shield,Wind,X} from 'lucide-react';
import {api,isCancelled} from '../api';
import {Badge,Button,Field,Toggle,useCancel,usePoll} from '../ui';
import {TorOpenCodePool} from './tor-opencode-pool';
import type {Notice} from '../panels';

const errorOf=(e:unknown)=>String((e as Error)?.message||e);

const stateBadge=(state:string):['healthy'|'cooldown'|'error'|'neutral',string]=>
  state==='connected'?['healthy','Connected']
  :state==='connecting'?['cooldown','Connecting…']
  :state==='not_installed'?['cooldown','Not installed']
  :state==='error'?['error','Needs attention']
  :['neutral','Disconnected'];

// ---------- Tor ----------
type TorInfo={
  state:string;running:boolean;busy:boolean;installed:boolean;helperPath:string;geoip:boolean;
  socksPort:number;controlPort:number;country:string;burnedCount:number;autoStart:boolean;
  egress:null|{ip:string;colo:string;loc?:string};lastError:string;
  config:{country:string;socksPort:number;controlPort:number;helperPath:string;autoStart:boolean};
};

export function TorPanel({notice,onChanged}:{notice:Notice;onChanged:()=>void}){
  const {data:s,reload,error}=usePoll<TorInfo>('/admin/tor/status',3000);
  const [form,setForm]=useState({country:'',socksPort:19050,controlPort:19051,helperPath:'',autoStart:false});
  const [dirty,setDirty]=useState(false);const [busy,setBusy]=useState('');
  useEffect(()=>{if(s&&!dirty)setForm({...s.config});},[s,dirty]);
  const edit=(patch:Partial<typeof form>)=>{setDirty(true);setForm(f=>({...f,...patch}));};
  const {start,cancel}=useCancel(false);
  async function run(name:string,path:string,body:unknown={},done=''){
    setBusy(name);
    try{
      await api(path,body,name==='connect'?start():undefined);
      if(done)notice(done);
      await reload();onChanged();return true;
    }catch(e){
      if(isCancelled(e))notice('Tor setup cancelled');
      else notice(errorOf(e),'error');
      await reload();return false;
    }finally{setBusy('');}
  }
  const [tone,label]=stateBadge(s?.state||'disconnected');
  const working=!!busy||!!s?.busy;
  const connected=!!s?.running;
  const needsInstall=!!s&&!s.installed;
  return <section className="section-block form-section warp-panel">
    <div className="section-top"><div className="section-title"><Lock size={19}/><h2>Tor</h2></div>{s&&<Badge state={tone}>{label}</Badge>}</div>
    <p className="muted">Routes requests through a local Tor daemon with cookie-authenticated control port rotation and per-circuit SOCKS isolation. Burned exit IPs are excluded automatically on rotation.</p>
    {!s?(error?<div className="error-banner" role="alert"><AlertCircle size={16}/><span>{error}</span><Button onClick={()=>void reload()}>Try again</Button></div>:<div className="loading"><Loader2 className="spin"/> Checking Tor…</div>):<>
      <div className="warp-stats">
        <div><span>Exit IP</span><strong className="mono">{s.egress?.ip||'-'}</strong></div>
        <div><span>Country / GeoIP</span><strong>{s.country||'Any'}{s.geoip?' · GeoIP':' · no GeoIP'}</strong></div>
        <div><span>SOCKS / Control</span><strong className="mono">:{s.socksPort} / :{s.controlPort}</strong></div>
        <div><span>Excluded exits</span><strong className="mono">{s.burnedCount}</strong></div>
      </div>
      {s.lastError&&!connected&&!working&&<div className="error-banner" role="alert"><AlertCircle size={16}/><span>{s.lastError}</span></div>}
      <div className="button-row">
        <Button variant="primary" disabled={working||needsInstall} onClick={()=>run('connect','/admin/tor/connect',{},'Tor is connected')}>{busy==='connect'?<Loader2 size={15} className="spin"/>:<Power size={15}/>}{connected?'Reconnect':'Connect'}</Button>
        {busy==='connect'&&<Button onClick={()=>{cancel();void api('/admin/tor/disconnect',{});}}><X size={15}/>Cancel</Button>}
        <Button disabled={working||!connected} onClick={()=>run('disconnect','/admin/tor/disconnect',{},'Tor disconnected')}>Disconnect</Button>
        <Button disabled={working||!connected} onClick={()=>run('rotate','/admin/tor/rotate',{},'Tor switched to a new circuit')}>{busy==='rotate'?<Loader2 size={15} className="spin"/>:<RefreshCw size={15}/>}New circuit</Button>
        {needsInstall&&<Button variant="primary" disabled={working} onClick={()=>run('install','/admin/tor/install',{},'Tor Expert Bundle installed')}>{busy==='install'?<Loader2 size={15} className="spin"/>:<Download size={15}/>}Download Tor Expert Bundle</Button>}
        <Button disabled={working} onClick={async()=>{setBusy('detect');await reload();setBusy('');}}><Search size={15}/>Detect</Button>
      </div>
      <p className="muted fine-print"><Info size={14}/> Tor exit nodes are public and frequently hit free-tier limits, but circuits rotate instantly without needing an account.</p>
      <TorOpenCodePool notice={notice} onChanged={onChanged}/>
      <details className="disclosure"><summary>Settings</summary>
        <div className="form-grid">
          <Field label="Exit country (optional)" hint="2-letter ISO code (e.g. DE, NL, US). Requires GeoIP data."><input maxLength={2} value={form.country} placeholder="Any" onChange={e=>edit({country:e.target.value.toUpperCase()})}/></Field>
          <Field label="SOCKS port"><input type="number" min={1024} max={65535} value={form.socksPort} onChange={e=>edit({socksPort:+e.target.value})}/></Field>
          <Field label="Control port"><input type="number" min={1024} max={65535} value={form.controlPort} onChange={e=>edit({controlPort:+e.target.value})}/></Field>
          <Field label="Helper path (optional)" hint={s.helperPath?`Using ${s.helperPath}`:'Auto-detected from bundle, OpenCode Rune, Tor Browser, or PATH.'}><input value={form.helperPath} placeholder="Auto" onChange={e=>edit({helperPath:e.target.value})}/></Field>
        </div>
        <Toggle checked={form.autoStart} onChange={v=>edit({autoStart:v})} label="Connect when Polygate starts" detail="Starts Tor automatically after a restart."/>
        <div className="form-actions"><Button variant="primary" disabled={!dirty||working} onClick={async()=>{if(await run('save','/admin/tor/settings',form,'Tor settings saved'))setDirty(false);}}>Save Tor settings</Button></div>
      </details>
    </>}
  </section>;
}

// ---------- Lantern ----------
type LanternInfo={
  state:string;running:boolean;busy:boolean;installed:boolean;coreInstalled:boolean;appInstalled:boolean;usingApp:boolean;
  helperPath:string;httpPort:number;socksPort:number;country:string;activeServer:string;serverCount:number;autoStart:boolean;
  egress:null|{ip:string;colo:string;loc?:string};lastError:string;
  config:{country:string;httpPort:number;socksPort:number;helperPath:string;autoStart:boolean};
};

export function LanternPanel({notice,onChanged}:{notice:Notice;onChanged:()=>void}){
  const {data:s,reload,error}=usePoll<LanternInfo>('/admin/lantern/status',3000);
  const [form,setForm]=useState({country:'',httpPort:18127,socksPort:18128,helperPath:'',autoStart:false});
  const [dirty,setDirty]=useState(false);const [busy,setBusy]=useState('');
  useEffect(()=>{if(s&&!dirty)setForm({...s.config});},[s,dirty]);
  const edit=(patch:Partial<typeof form>)=>{setDirty(true);setForm(f=>({...f,...patch}));};
  const {start,cancel}=useCancel(false);
  async function run(name:string,path:string,body:unknown={},done=''){
    setBusy(name);
    try{
      await api(path,body,name==='connect'?start():undefined);
      if(done)notice(done);
      await reload();onChanged();return true;
    }catch(e){
      if(isCancelled(e))notice('Lantern setup cancelled');
      else notice(errorOf(e),'error');
      await reload();return false;
    }finally{setBusy('');}
  }
  const [tone,label]=stateBadge(s?.state||'disconnected');
  const working=!!busy||!!s?.busy;
  const connected=!!s?.running;
  const needsInstall=!!s&&!s.installed;
  return <section className="section-block form-section warp-panel">
    <div className="section-top"><div className="section-title"><Flame size={19}/><h2>Lantern</h2></div>{s&&<Badge state={tone}>{label}</Badge>}</div>
    <p className="muted">Uses the running Lantern desktop service (127.0.0.1:14986) if connected, or runs headless <code>lantern-radiance</code> with domain-fronted server discovery and tag rotation.</p>
    {!s?(error?<div className="error-banner" role="alert"><AlertCircle size={16}/><span>{error}</span><Button onClick={()=>void reload()}>Try again</Button></div>:<div className="loading"><Loader2 className="spin"/> Checking Lantern…</div>):<>
      <div className="warp-stats">
        <div><span>Exit IP</span><strong className="mono">{s.egress?.ip||'-'}</strong></div>
        <div><span>Mode</span><strong>{s.usingApp?'Lantern app':s.coreInstalled?'lantern-radiance':s.appInstalled?'Lantern app (off)':'Missing'}</strong></div>
        <div><span>Server / pool</span><strong className="mono">{s.activeServer||'-'} ({s.serverCount})</strong></div>
        <div><span>Local HTTP proxy</span><strong className="mono">127.0.0.1:{s.httpPort}</strong></div>
      </div>
      {s.lastError&&!connected&&!working&&<div className="error-banner" role="alert"><AlertCircle size={16}/><span>{s.lastError}</span></div>}
      <div className="button-row">
        {needsInstall&&<a className="text-button" href="https://lantern.io/download" target="_blank" rel="noopener noreferrer"><Download size={15}/>Download Lantern</a>}
        <Button variant="primary" disabled={working||needsInstall} onClick={()=>run('connect','/admin/lantern/connect',{},'Lantern is connected')}>{busy==='connect'?<Loader2 size={15} className="spin"/>:<Power size={15}/>}{connected?'Reconnect':'Connect'}</Button>
        {busy==='connect'&&<Button onClick={()=>{cancel();void api('/admin/lantern/disconnect',{});}}><X size={15}/>Cancel</Button>}
        <Button disabled={working||!connected} onClick={()=>run('disconnect','/admin/lantern/disconnect',{},'Lantern disconnected')}>Disconnect</Button>
        <Button disabled={working||!connected||s.usingApp} onClick={()=>run('rotate','/admin/lantern/rotate',{},'Lantern switched server')}>{busy==='rotate'?<Loader2 size={15} className="spin"/>:<RefreshCw size={15}/>}Rotate server</Button>
        <Button disabled={working||!s.coreInstalled} onClick={()=>run('servers','/admin/lantern/servers',{},'Lantern server list refreshed')}>Refresh servers</Button>
        <Button disabled={working} onClick={async()=>{setBusy('detect');await reload();setBusy('');}}><Search size={15}/>Detect</Button>
      </div>
      <details className="disclosure"><summary>Settings</summary>
        <div className="form-grid">
          <Field label="Country filter (optional)" hint="2-letter ISO code (e.g. US, DE)."><input maxLength={2} value={form.country} placeholder="Any" onChange={e=>edit({country:e.target.value.toUpperCase()})}/></Field>
          <Field label="HTTP proxy port"><input type="number" min={1024} max={65535} value={form.httpPort} onChange={e=>edit({httpPort:+e.target.value})}/></Field>
          <Field label="SOCKS port"><input type="number" min={1024} max={65535} value={form.socksPort} onChange={e=>edit({socksPort:+e.target.value})}/></Field>
          <Field label="Helper path (optional)" hint={s.helperPath?`Using ${s.helperPath}`:'Put lantern-radiance.exe in %LOCALAPPDATA%\\Programs\\Lantern or PATH.'}><input value={form.helperPath} placeholder="Auto" onChange={e=>edit({helperPath:e.target.value})}/></Field>
        </div>
        <Toggle checked={form.autoStart} onChange={v=>edit({autoStart:v})} label="Connect when Polygate starts" detail="Starts Lantern automatically after a restart."/>
        <div className="form-actions"><Button variant="primary" disabled={!dirty||working} onClick={async()=>{if(await run('save','/admin/lantern/settings',form,'Lantern settings saved'))setDirty(false);}}>Save Lantern settings</Button></div>
      </details>
    </>}
  </section>;
}

// ---------- URnetwork ----------
type UrnetworkInfo={
  state:string;running:boolean;busy:boolean;hasAccount:boolean;hasSavedProxy:boolean;autoStart:boolean;
  egress:null|{ip:string;colo:string;loc?:string};lastError:string;
  config:{autoStart:boolean};
};

export function UrnetworkPanel({notice,onChanged}:{notice:Notice;onChanged:()=>void}){
  const {data:s,reload,error}=usePoll<UrnetworkInfo>('/admin/urnetwork/status',3000);
  const [autoStart,setAutoStart]=useState(false);const [dirty,setDirty]=useState(false);const [busy,setBusy]=useState('');
  useEffect(()=>{if(s&&!dirty)setAutoStart(!!s.config.autoStart);},[s,dirty]);
  async function run(name:string,path:string,body:unknown={},done=''){
    setBusy(name);
    try{await api(path,body);if(done)notice(done);await reload();onChanged();return true;}
    catch(e){notice(errorOf(e),'error');await reload();return false;}
    finally{setBusy('');}
  }
  const [tone,label]=stateBadge(s?.state||'disconnected');
  const working=!!busy||!!s?.busy;
  const connected=!!s?.running;
  return <section className="section-block form-section warp-panel">
    <div className="section-top"><div className="section-title"><Network size={19}/><h2>URnetwork</h2></div>{s&&<Badge state={tone}>{label}</Badge>}</div>
    <p className="muted">Zero-binary residential HTTP proxy created automatically via <code>api.bringyour.com</code> (no email, password, or card). Credentials stay strictly inside Polygate's encrypted vault.</p>
    {!s?(error?<div className="error-banner" role="alert"><AlertCircle size={16}/><span>{error}</span><Button onClick={()=>void reload()}>Try again</Button></div>:<div className="loading"><Loader2 className="spin"/> Checking URnetwork…</div>):<>
      <div className="warp-stats">
        <div><span>Residential IP</span><strong className="mono">{s.egress?.ip||'-'}</strong></div>
        <div><span>Location / Colo</span><strong>{s.egress?.loc||s.egress?.colo||'-'}</strong></div>
        <div><span>Account</span><strong>{s.hasAccount?'Saved in vault':'Auto-created on connect'}</strong></div>
      </div>
      {s.lastError&&!connected&&!working&&<div className="error-banner" role="alert"><AlertCircle size={16}/><span>{s.lastError}</span></div>}
      <div className="button-row">
        <Button variant="primary" disabled={working} onClick={()=>run('connect','/admin/urnetwork/connect',{},'URnetwork connected')}>{busy==='connect'?<Loader2 size={15} className="spin"/>:<Power size={15}/>}{connected?'Reconnect':'Connect'}</Button>
        <Button disabled={working||!connected} onClick={()=>run('disconnect','/admin/urnetwork/disconnect',{},'URnetwork disconnected')}>Disconnect</Button>
        <Button disabled={working} onClick={()=>run('rotate','/admin/urnetwork/rotate',{},'Provisioned new residential exit')}>{busy==='rotate'?<Loader2 size={15} className="spin"/>:<RefreshCw size={15}/>}New residential IP</Button>
        <Button disabled={working} onClick={async()=>{setBusy('detect');await reload();setBusy('');}}><Search size={15}/>Detect</Button>
      </div>
      <p className="muted fine-print"><Info size={14}/> URnetwork's free plan holds one proxy at a time and picks the location automatically. Rotating removes the old proxy client and provisions a fresh residential address.</p>
      <details className="disclosure"><summary>Settings</summary>
        <Toggle checked={autoStart} onChange={v=>{setAutoStart(v);setDirty(true);}} label="Connect when Polygate starts" detail="Reuses the saved residential proxy if it still answers."/>
        <div className="form-actions"><Button variant="primary" disabled={!dirty||working} onClick={async()=>{if(await run('save','/admin/urnetwork/settings',{autoStart},'URnetwork settings saved'))setDirty(false);}}>Save URnetwork settings</Button></div>
      </details>
    </>}
  </section>;
}

// ---------- Mullvad & Windscribe ----------
type VpnClientInfo={
  client:string;name:string;state:string;running:boolean;busy:boolean;installed:boolean;owned:boolean;
  helperPath:string;location:string;autoStart:boolean;
  egress:null|{ip:string;colo:string;loc?:string};lastError:string;
  config:{location:string;locations:string[];autoStart:boolean};
};

export function VpnClientPanel({client,notice,onChanged}:{client:'mullvad'|'windscribe';notice:Notice;onChanged:()=>void}){
  const title=client==='mullvad'?'Mullvad VPN':'Windscribe';
  const Icon=client==='mullvad'?Shield:Wind;
  const {data:s,reload,error}=usePoll<VpnClientInfo>(`/admin/${client}/status`,3000);
  const [form,setForm]=useState({location:'',locationsText:'',autoStart:false});
  const [dirty,setDirty]=useState(false);const [busy,setBusy]=useState('');
  useEffect(()=>{
    if(s&&!dirty)setForm({location:s.config.location||'',locationsText:(s.config.locations||[]).join(', '),autoStart:!!s.config.autoStart});
  },[s,dirty]);
  const edit=(patch:Partial<typeof form>)=>{setDirty(true);setForm(f=>({...f,...patch}));};
  async function run(name:string,path:string,body:unknown={},done=''){
    setBusy(name);
    try{await api(path,body);if(done)notice(done);await reload();onChanged();return true;}
    catch(e){notice(errorOf(e),'error');await reload();return false;}
    finally{setBusy('');}
  }
  const [tone,label]=stateBadge(s?.state||'disconnected');
  const working=!!busy||!!s?.busy;
  const connected=!!s?.running;
  const needsInstall=!!s&&!s.installed;
  const save=()=>{
    const locations=form.locationsText.split(',').map(x=>x.trim()).filter(Boolean);
    void run('save',`/admin/${client}/settings`,{location:form.location.trim(),locations,autoStart:form.autoStart},`${title} settings saved`).then(ok=>{if(ok)setDirty(false);});
  };
  return <section className="section-block form-section warp-panel">
    <div className="section-top"><div className="section-title"><Icon size={19}/><h2>{title}</h2></div>{s&&<Badge state={tone}>{label}</Badge>}</div>
    <p className="muted">Controls your installed {title} CLI system-wide. Polygate records an ownership marker so on shutdown it only disconnects a VPN it started itself.</p>
    {!s?(error?<div className="error-banner" role="alert"><AlertCircle size={16}/><span>{error}</span><Button onClick={()=>void reload()}>Try again</Button></div>:<div className="loading"><Loader2 className="spin"/> Checking {title}…</div>):<>
      <div className="warp-stats">
        <div><span>Exit IP</span><strong className="mono">{s.egress?.ip||'-'}</strong></div>
        <div><span>Location</span><strong>{s.location||'-'}</strong></div>
        <div><span>CLI</span><strong>{s.installed?'Installed':'Not found'}</strong></div>
        <div><span>Managed</span><strong>{s.owned?'Started by Polygate':'External'}</strong></div>
      </div>
      {s.lastError&&!connected&&!working&&<div className="error-banner" role="alert"><AlertCircle size={16}/><span>{s.lastError}</span></div>}
      <div className="button-row">
        {needsInstall&&<a className="text-button" href={client==='mullvad'?'https://mullvad.net/en/download/windows':'https://windscribe.com/download/'} target="_blank" rel="noopener noreferrer"><Download size={15}/>Download {title}</a>}
        <Button variant="primary" disabled={working||needsInstall} onClick={()=>run('connect',`/admin/${client}/connect`,{},`${title} connected`)}>{busy==='connect'?<Loader2 size={15} className="spin"/>:<Power size={15}/>}{connected?'Reconnect':'Connect'}</Button>
        <Button disabled={working||!connected} onClick={()=>run('disconnect',`/admin/${client}/disconnect`,{},`${title} disconnected`)}>Disconnect</Button>
        <Button disabled={working||needsInstall} onClick={()=>run('rotate',`/admin/${client}/rotate`,{},`${title} switched location`)}>{busy==='rotate'?<Loader2 size={15} className="spin"/>:<RefreshCw size={15}/>}Rotate location</Button>
        <Button disabled={working} onClick={async()=>{setBusy('detect');await reload();setBusy('');}}><Search size={15}/>Detect</Button>
      </div>
      <p className="muted fine-print"><Info size={14}/> Unlike Surfshark, Psiphon, Tor, Lantern, and URnetwork (which isolate only gateway traffic), {title} CLI routes the entire computer.</p>
      <details className="disclosure"><summary>Settings</summary>
        <div className="form-grid">
          <Field label="Default location (optional)" hint={client==='mullvad'?'Country or city code (e.g. se, de, nl-ams).':'Location name or best.'}><input value={form.location} placeholder={client==='mullvad'?'se':'best'} onChange={e=>edit({location:e.target.value})}/></Field>
          <Field label="Rotation locations (comma-separated)" hint={client==='mullvad'?'Defaults to se, de, nl, ch, no, fi, ro, at.':'Add location names to rotate between.'}><input value={form.locationsText} placeholder={client==='mullvad'?'se, de, nl, ch':'US, DE, NL'} onChange={e=>edit({locationsText:e.target.value})}/></Field>
        </div>
        <Toggle checked={form.autoStart} onChange={v=>edit({autoStart:v})} label="Connect when Polygate starts" detail={`Connects ${title} automatically after a restart.`}/>
        <div className="form-actions"><Button variant="primary" disabled={!dirty||working} onClick={save}>Save {title} settings</Button></div>
      </details>
    </>}
  </section>;
}
