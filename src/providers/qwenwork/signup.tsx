import {useEffect,useRef,useState} from 'react';
import {AlertCircle,Bot,ChevronRight,Cpu,Loader2,Pause,Play,ShieldCheck,Square,Terminal,Trash2,Wrench} from 'lucide-react';
import {Badge,Button,Field,Progress,Select,Toggle,when} from '../../ui';
import {api} from '../../api';
import type {QwenAutoGenConfig,QwenExitSource,QwenMailProvider,TempTfSettings} from '../../../backend/types';
import type {SignupJob,SignupState} from '../../../backend/providers/qwenwork/generator';
import type {QwenAutoGenSnapshot} from '../../../backend/providers/qwenwork/autogen';

type BrowserStatus={available:boolean;canInstall:boolean;install:{running:boolean;ok:boolean;error:string}};
type ExitSummary={psiphon:string[];surfshark:string[];routes:{id:string;name:string}[];poolCount:number;warpReady:boolean};
type SignupSnap={job:SignupJob|null;workers?:SignupJob[];mailReady?:boolean;cloudflareReady?:boolean;mailProvider?:QwenMailProvider;temptf?:TempTfSettings;tempmailLolReady?:boolean;tempmailLol?:{apiKeySet:boolean;domain:string;community:boolean};usableDomains?:string[];exitSummary?:ExitSummary;autogen?:QwenAutoGenSnapshot};

const EXIT_SOURCES:{id:QwenExitSource;label:string}[]=[
  {id:'psiphon',label:'Psiphon'},
  {id:'surfshark',label:'Surfshark'},
  {id:'routes',label:'PolyGate Proxies'},
  {id:'warp',label:'WARP'},
  {id:'pool',label:'Proxy Pool'},
  {id:'pin',label:'Pinned Proxy'},
  {id:'direct',label:'Direct IP'},
];

const STATE_BADGE:Record<SignupState,{text:string;tone:string}>={
  starting:{text:'starting',tone:'neutral'},
  waiting:{text:'running',tone:'good'},
  captcha:{text:'click captcha',tone:'warn'},
  complete:{text:'added',tone:'good'},
  failed:{text:'failed',tone:'bad'},
  cancelled:{text:'stopped',tone:'warn'},
};

const isLive=(s:SignupState)=>s==='starting'||s==='waiting'||s==='captcha';

function IpSourcesField({sources,onSources,vpnMode,onVpnMode,vpnPick,onVpnPick,pinnedProxy,onPinnedProxy,summary,disabled}:{
  sources:QwenExitSource[];
  onSources:(next:QwenExitSource[])=>void;
  vpnMode:'spread'|'single';
  onVpnMode:(next:'spread'|'single')=>void;
  vpnPick:string;
  onVpnPick:(next:string)=>void;
  pinnedProxy:string;
  onPinnedProxy:(next:string)=>void;
  summary?:ExitSummary;
  disabled:boolean;
}){
  const toggle=(id:QwenExitSource)=>{
    const has=sources.includes(id);
    if(has&&sources.length===1)return;
    onSources(has?sources.filter(x=>x!==id):[...sources,id]);
  };
  const suffix=(id:QwenExitSource)=>{
    if(!summary)return '';
    if(id==='psiphon')return ` (${summary.psiphon.length||'off'})`;
    if(id==='surfshark')return ` (${summary.surfshark.length||'off'})`;
    if(id==='routes')return ` (${summary.routes.length})`;
    if(id==='pool')return ` (${summary.poolCount})`;
    if(id==='warp')return summary.warpReady?' (on)':' (off)';
    return '';
  };
  const regions=[
    ...(sources.includes('psiphon')?(summary?.psiphon||[]).map(r=>({key:`psiphon:${r}`,label:`Psiphon · ${r}`})):[]),
    ...(sources.includes('surfshark')?(summary?.surfshark||[]).map(r=>({key:`surfshark:${r}`,label:`Surfshark · ${r}`})):[]),
  ];
  const usesVpn=sources.includes('psiphon')||sources.includes('surfshark');

  return <>
    <div className="field" style={{marginTop:8}}>
      <span>IP Sources (PolyGate Routes)</span>
      <div className="chip-row" style={{marginTop:6}}>
        {EXIT_SOURCES.map(src=>{
          const on=sources.includes(src.id);
          return <button key={src.id} type="button" disabled={disabled} aria-pressed={on}
            className={`button ${on?'primary':''}`} onClick={()=>toggle(src.id)}>
            {src.label}{suffix(src.id)}
          </button>;
        })}
      </div>
    </div>
    {(usesVpn||sources.includes('pin'))&&<div className="form-grid three" style={{marginTop:10}}>
      {usesVpn&&<Field label="VPN Exit Mode">
        <Select aria-label="VPN exit mode" value={vpnMode} disabled={disabled} onChange={v=>onVpnMode(v==='single'?'single':'spread')}>
          <option value="spread">Spread across regions</option>
          <option value="single">Single region</option>
        </Select>
      </Field>}
      {usesVpn&&vpnMode==='single'&&<Field label="VPN Region">
        <Select aria-label="VPN region" value={vpnPick} disabled={disabled} onChange={onVpnPick}>
          <option value="">First ready region</option>
          {regions.map(r=><option key={r.key} value={r.key}>{r.label}</option>)}
        </Select>
      </Field>}
      {sources.includes('pin')&&<Field label="Pinned Proxy URL" hint="Used when Pinned Proxy is selected">
        <input aria-label="Pinned proxy" placeholder="socks5://127.0.0.1:1080" value={pinnedProxy} disabled={disabled} onChange={e=>onPinnedProxy(e.target.value)}/>
      </Field>}
    </div>}
  </>;
}

export function QwenSignup({mode,onAdded,goEmail}:{mode:'manual'|'autogen';onAdded:()=>void;goEmail?:()=>void}){
  const [browser,setBrowser]=useState<BrowserStatus|null>(null);
  const [snap,setSnap]=useState<SignupSnap|null>(null);
  const [sources,setSources]=useState<QwenExitSource[]>(['psiphon','surfshark','routes','direct']);
  const [vpnMode,setVpnMode]=useState<'spread'|'single'>('spread');
  const [vpnPick,setVpnPick]=useState('');
  const [proxy,setProxy]=useState('');
  const [autoCreds,setAutoCreds]=useState<boolean|null>(null);
  const [mailProvider,setMailProvider]=useState<QwenMailProvider|null>(null);
  const [domain,setDomain]=useState('');
  const [email,setEmail]=useState('');
  const [password,setPassword]=useState('');
  const [count,setCount]=useState(1);
  const [concurrency,setConcurrency]=useState(2);
  const [minutes,setMinutes]=useState(15);
  const [autoCfg,setAutoCfg]=useState<QwenAutoGenConfig|null>(null);
  const dirty=useRef(false);
  const revision=useRef(0);
  const queued=useRef(Promise.resolve());
  const pendingSave=useRef<null|(()=>void)>(null);
  const [saveState,setSaveState]=useState('');
  const [autoDrafts,setAutoDrafts]=useState<Record<string,string>>({});
  const saveTimerRef=useRef<ReturnType<typeof setTimeout>|null>(null);
  const [expanded,setExpanded]=useState<Record<string,boolean>>({});
  const [busy,setBusy]=useState(false);
  const [error,setError]=useState('');

  const allWorkers=snap?.workers?.length?snap.workers:snap?.job?[snap.job]:[];
  const shownWorkers=allWorkers.filter(w=>mode==='autogen'?w.kind==='autogen':w.kind!=='autogen');
  const autogen=snap?.autogen;
  const autogenActive=!!autogen&&['running','stopping'].includes(autogen.status);
  const runningCount=shownWorkers.filter(w=>isLive(w.state)).length;
  const fastPoll=allWorkers.some(w=>isLive(w.state))||autogenActive||!!browser?.install.running;
  const notifiedIdsRef=useRef(new Set<string>());

  async function load(){
    try{
      const before=revision.current;
      const [b,s]=await Promise.all([api('/admin/browser'),api('/admin/qwenwork/signup')]);
      setBrowser(b);
      setSnap(s as SignupSnap);
      if((s as SignupSnap).autogen&&!dirty.current&&before===revision.current)setAutoCfg((s as SignupSnap).autogen!.config);
      setError('');
    }catch(e){setError((e as Error).message);}
  }
  useEffect(()=>{
    let added=false;
    for(const w of allWorkers){
      if(w.state==='complete'&&!notifiedIdsRef.current.has(w.id)){
        notifiedIdsRef.current.add(w.id);
        added=true;
      }
    }
    if(added)onAdded();
  },[allWorkers]);
  useEffect(()=>{
    void load();
    const timer=setInterval(()=>{if(!document.hidden)void load();},fastPoll?2000:10000);
    return ()=>clearInterval(timer);
  },[fastPoll]);

  async function run(fn:()=>Promise<void>){
    setBusy(true);setError('');
    try{await fn();}catch(e){setError((e as Error).message);}finally{setBusy(false);}
  }

  const cloudflareReady=snap?.cloudflareReady??!!snap?.mailReady;
  const tempmailLolReady=!!snap?.tempmailLolReady;
  const isMailSourceReady=(mp:QwenMailProvider)=>mp==='temptf'?true:mp==='tempmail_lol'?tempmailLolReady:cloudflareReady;
  const activeManualMail:QwenMailProvider=mailProvider??snap?.mailProvider??'cloudflare';
  const manualMailReady=isMailSourceReady(activeManualMail);
  const activeAutoMail:QwenMailProvider=autoCfg?.mailProvider??snap?.mailProvider??'cloudflare';
  const activeMailReady=mode==='autogen'?isMailSourceReady(activeAutoMail):manualMailReady;
  const activeProviderForMode=mode==='autogen'?activeAutoMail:activeManualMail;
  const domains=snap?.usableDomains||[];
  const tfProviders=snap?.temptf?.providers||['outlook','hotmail','gmail'];
  const parseMailProvider=(v:string):QwenMailProvider=>v==='temptf'?'temptf':v==='tempmail_lol'?'tempmail_lol':'cloudflare';
  const useAutoCreds=autoCreds??manualMailReady;

  function startManual(){
    void run(async()=>{
      const timeoutMinutes=Number.isNaN(minutes)?15:minutes;
      const safeCount=Number.isNaN(count)?1:count;
      const safeConc=Number.isNaN(concurrency)?2:concurrency;
      await api('/admin/qwenwork/signup',{
        action:'start',
        sources,
        vpnMode,
        vpnPick:vpnMode==='single'?vpnPick:'',
        proxy:sources.includes('pin')?proxy:'',
        mailProvider:activeManualMail,
        autoCredentials:useAutoCreds,
        domain:useAutoCreds&&activeManualMail==='cloudflare'?domain:'',
        email:useAutoCreds?'':email,
        password:useAutoCreds?'':password,
        count:safeCount,
        concurrency:safeConc,
        timeoutMinutes,
        allowConcurrent:true,
      });
      setPassword('');
      await load();
    });
  }
  function cancel(id?:string){
    void run(async()=>{await api('/admin/qwenwork/signup',{action:'cancel',id});await load();});
  }
  function removeWorker(id:string){
    void run(async()=>{await api('/admin/qwenwork/signup',{action:'remove',id});await load();});
  }
  function clearFinished(){
    void run(async()=>{await api('/admin/qwenwork/signup',{action:'clear'});await load();});
  }
  function install(){
    void run(async()=>{await api('/admin/browser/install',{});await load();});
  }
  function saveAutoConfig(next:QwenAutoGenConfig,immediate=false){
    setAutoCfg(next);
    dirty.current=true;
    const generation=++revision.current;
    setSaveState('Saving…');
    if(saveTimerRef.current)clearTimeout(saveTimerRef.current);
    const commit=()=>{
      pendingSave.current=null;
      queued.current=queued.current.then(async()=>{
        try{
          await api('/admin/qwenwork/signup',{action:'autogen-config',config:next});
          if(generation===revision.current){dirty.current=false;setSaveState('Saved');}
        }catch{
          if(generation===revision.current)setSaveState('Save failed');
        }
      });
    };
    pendingSave.current=commit;
    if(immediate)commit();
    else saveTimerRef.current=setTimeout(commit,400);
  }
  useEffect(()=>()=>{if(saveTimerRef.current)clearTimeout(saveTimerRef.current);pendingSave.current?.();},[]);
  type AutoNumKey='target'|'attemptLimit'|'concurrency'|'cooldownSeconds'|'failureLimit'|'timeoutMinutes';
  const numAutoVal=(key:AutoNumKey)=>autoDrafts[key]??String(autoCfg?.[key]??'');
  const setNumAutoVal=(key:AutoNumKey,raw:string,min:number,max:number)=>{
    setAutoDrafts(d=>({...d,[key]:raw}));
    if(!autoCfg||raw.trim()==='')return;
    const n=Math.floor(Number(raw));
    if(!Number.isFinite(n))return;
    const clamped=Math.max(min,Math.min(max,n));
    const next={...autoCfg,[key]:clamped};
    if(key==='target')next.attemptLimit=Math.max(next.attemptLimit,clamped);
    saveAutoConfig(next);
  };
  const blurNumAutoVal=(key:AutoNumKey,min:number,max:number)=>{
    if(!autoCfg)return;
    const raw=autoDrafts[key];
    setAutoDrafts(d=>{const {[key]:_ignored,...rest}=d;return rest;});
    if(raw===undefined)return;
    const n=Math.floor(Number(raw));
    const clamped=Number.isFinite(n)&&raw.trim()!==''?Math.max(min,Math.min(max,n)):min;
    const next={...autoCfg,[key]:clamped};
    if(key==='target')next.attemptLimit=Math.max(next.attemptLimit,clamped);
    if(next[key]!==autoCfg[key]||next.attemptLimit!==autoCfg.attemptLimit)saveAutoConfig(next,true);
  };
  function startAuto(){
    if(saveTimerRef.current){clearTimeout(saveTimerRef.current);saveTimerRef.current=null;}
    void run(async()=>{
      pendingSave.current=null;
      await queued.current;
      await api('/admin/qwenwork/signup',{action:'autogen-start',config:autoCfg});
      dirty.current=false;setSaveState('Saved');
      setAutoDrafts({});
      await load();
    });
  }
  function autoAction(action:'autogen-pause'|'autogen-resume'|'autogen-stop'){
    void run(async()=>{await api('/admin/qwenwork/signup',{action});await load();});
  }

  const banners=<>
    {browser&&!browser.available&&<div className="dialog-note warn">
      <ShieldCheck size={16}/>
      <p style={{flex:1}}><strong>Chromium required:</strong> {browser.install.running?'Installing Chromium for browser signup windows…':'Install Chromium to launch QwenWork signup browsers.'}</p>
      {browser.canInstall&&<Button disabled={busy||browser.install.running} onClick={install}>{browser.install.running?<Loader2 size={14} className="spin"/>:null}Install Chromium</Button>}
    </div>}
    {browser?.install.error&&<div className="dialog-note warn" role="alert"><AlertCircle size={16}/><p style={{flex:1}}>{browser.install.error}</p></div>}
    {snap&&!activeMailReady&&<div className="dialog-note warn">
      <AlertCircle size={16}/>
      <p style={{flex:1}}>{activeProviderForMode==='tempmail_lol'
        ?<><strong>TempMail.lol API key required:</strong> Save your API key in Email setup, or switch Email Source to <span className="mono">temp.tf</span>.</>
        :<><strong>Email setup required:</strong> Configure a Cloudflare Mail Worker &amp; catch-all domain, or switch Email Source to <span className="mono">temp.tf</span>.</>}</p>
      {goEmail&&<Button onClick={goEmail}>Open Email Setup</Button>}
    </div>}
    {error&&<div className="dialog-note warn" role="alert"><AlertCircle size={16}/><p style={{flex:1}}>{error}</p><Button onClick={()=>void load()}>Reload</Button></div>}
  </>;

  const workerBoard=<section className="section-block form-section">
    <div className="section-top">
      <div className="section-title"><Cpu size={18}/><h2>Worker Processes &amp; Logs</h2></div>
      <div className="row-actions">
        <span className="subtle">{runningCount} running</span>
        {shownWorkers.some(w=>!isLive(w.state))&&<Button variant="quiet" disabled={busy} onClick={clearFinished}>Clear finished</Button>}
      </div>
    </div>
    {shownWorkers.length?<div className="worker-board">{shownWorkers.map(w=>{
      const live=isLive(w.state);
      const open=expanded[w.id]??live;
      const st=STATE_BADGE[w.state];
      const tail=w.logs.length?w.logs.join('\n'):`Worker ${w.id.slice(0,8)} starting (${w.exitLabel})…`;
      return <div key={w.id} className={`worker-card ${live?'live':''}`}>
        <div className="worker-card-head">
          <button type="button" className="worker-card-toggle" onClick={()=>setExpanded(s=>({...s,[w.id]:!open}))} aria-expanded={open} title={w.id}>
            <ChevronRight size={15} className={open?'rot':''}/>
            <b className="mono">{w.id.slice(0,8)}</b>
          </button>
          <Badge state={st.tone}>{st.text}</Badge>
          {w.email&&<span className="mono text-xs muted truncate" title={w.name?`${w.name} <${w.email}>`:w.email}>{w.email}</span>}
          <span className="mono text-xs faint">{w.exitLabel}</span>
          <span className="text-xs muted truncate">{w.message}</span>
          <span className="spacer"/>
          {live
            ?<Button variant="danger" disabled={busy} onClick={()=>cancel(w.id)}><Square size={14}/>Kill</Button>
            :<Button variant="quiet" disabled={busy} onClick={()=>removeWorker(w.id)} aria-label={`Remove ${w.id}`}><Trash2 size={14}/></Button>}
        </div>
        {open&&<pre className="code-block worker-log">{tail}</pre>}
      </div>;
    })}</div>:<p className="muted">No worker runs recorded in this session yet.</p>}
  </section>;

  if(mode==='autogen'){
    if(!autoCfg)return <div className="loading"><Loader2 className="spin"/> Loading Auto Generate…</div>;
    const goalTotal=autogen?.config.mode==='goal'?autogen.config.target:(autogen?.config.attemptLimit||autoCfg.attemptLimit);
    const goalCurrent=autogen?.config.mode==='goal'?(autogen?.counts.succeeded||0):(autogen?.counts.completedAttempts||0);
    const pct=goalTotal>0?Math.min(100,Math.round((goalCurrent/goalTotal)*100)):0;

    return <div className="stack-lg">
      <div role="status" className="subtle">{saveState} {saveState==='Save failed'&&autoCfg&&<Button onClick={()=>saveAutoConfig(autoCfg,true)}>Retry</Button>}</div>
      {banners}
      <section className="section-block form-section">
        <div className="section-top">
          <div className="section-title"><Bot size={19}/><h2>Auto Generate Controller</h2></div>
          <Badge state={autogen?.status==='running'||autogen?.status==='completed'?'healthy':autogen?.status==='paused'?'cooldown':autogen?.status==='failed'?'error':'neutral'}>
            {(autogen?.status||'idle').toUpperCase()}{autogen?.reason?` · ${autogen.reason}`:''}
          </Badge>
        </div>
        <p className="subtle">Runs fingerprinted QwenWork browser signups with auto-generated identities and verification (Cloudflare Mail, <span className="mono">temp.tf</span>, or TempMail.lol v3) until your target account count or attempt budget is reached.</p>

        <div className="warp-stats" style={{marginBottom:12}}>
          <div><span>Added</span><strong>{autogen?.counts.succeeded||0}</strong></div>
          <div><span>Attempts</span><strong>{autogen?.counts.completedAttempts||0} / {autogen?.counts.attempts||0}</strong></div>
          <div><span>Active Slots</span><strong>{autogen?.active||0}</strong></div>
          <div><span>Failed</span><strong>{autogen?.counts.failed||0}</strong></div>
        </div>

        {(autogenActive||(autogen?.counts.attempts||0)>0)&&<div className="progress-block" style={{marginBottom:14}}>
          <Progress value={pct} label="Auto Generate progress"/>
          <small>{goalCurrent} of {goalTotal} {autogen?.config.mode==='goal'?'accounts added':'attempts'}</small>
        </div>}

        <div className="form-grid three">
          <Field label="Run Mode"><Select aria-label="Auto Generate mode" value={autoCfg.mode} disabled={busy||autogenActive}
            onChange={v=>saveAutoConfig({...autoCfg,mode:v==='attempts'?'attempts':'goal'})}>
            <option value="goal">Reach Target Account Count</option>
            <option value="attempts">Fixed Attempt Budget</option>
          </Select></Field>
          {autoCfg.mode==='goal'&&<Field label="Target Accounts"><input type="number" aria-label="Target accounts" min={1} max={1000} value={numAutoVal('target')} disabled={busy||autogenActive}
            onChange={e=>setNumAutoVal('target',e.target.value,1,1000)} onBlur={()=>blurNumAutoVal('target',1,1000)}/></Field>}
          <Field label="Max Attempts Cap"><input type="number" aria-label="Max attempts" min={1} max={10000} value={numAutoVal('attemptLimit')} disabled={busy||autogenActive}
            onChange={e=>setNumAutoVal('attemptLimit',e.target.value,1,10000)} onBlur={()=>blurNumAutoVal('attemptLimit',1,10000)}/></Field>
          <Field label="Concurrency (browsers)"><input type="number" aria-label="Auto parallel" min={1} max={5} value={numAutoVal('concurrency')} disabled={busy||autogenActive}
            onChange={e=>setNumAutoVal('concurrency',e.target.value,1,5)} onBlur={()=>blurNumAutoVal('concurrency',1,5)}/></Field>
          <Field label="Slot Cooldown (sec)"><input type="number" aria-label="Slot cooldown" min={0} max={3600} value={numAutoVal('cooldownSeconds')} disabled={busy||autogenActive}
            onChange={e=>setNumAutoVal('cooldownSeconds',e.target.value,0,3600)} onBlur={()=>blurNumAutoVal('cooldownSeconds',0,3600)}/></Field>
          <Field label="Consecutive Failure Limit"><input type="number" aria-label="Failure limit" min={1} max={100} value={numAutoVal('failureLimit')} disabled={busy||autogenActive}
            onChange={e=>setNumAutoVal('failureLimit',e.target.value,1,100)} onBlur={()=>blurNumAutoVal('failureLimit',1,100)}/></Field>
          <Field label="Timeout (minutes)"><input type="number" aria-label="Auto timeout" min={1} max={30} value={numAutoVal('timeoutMinutes')} disabled={busy||autogenActive}
            onChange={e=>setNumAutoVal('timeoutMinutes',e.target.value,1,30)} onBlur={()=>blurNumAutoVal('timeoutMinutes',1,30)}/></Field>
          <Field label="Email Source"><Select aria-label="Auto email source" value={activeAutoMail} disabled={busy||autogenActive}
            onChange={v=>saveAutoConfig({...autoCfg,mailProvider:parseMailProvider(v)})}>
            <option value="cloudflare">Cloudflare Mail ({domains.length} domains)</option>
            <option value="temptf">temp.tf ({tfProviders.join(', ')})</option>
            <option value="tempmail_lol">TempMail.lol API v3{tempmailLolReady?'':' (API key needed)'}</option>
          </Select></Field>
          {activeAutoMail==='cloudflare'&&<Field label="Mail Domain"><Select aria-label="Auto mail domain" value={autoCfg.domain} disabled={busy||autogenActive}
            onChange={v=>saveAutoConfig({...autoCfg,domain:v})}>
            <option value="">Rotate all domains ({domains.length})</option>
            {domains.map(d=><option key={d} value={d}>{d}</option>)}
          </Select></Field>}
        </div>

        <IpSourcesField sources={autoCfg.sources} onSources={next=>saveAutoConfig({...autoCfg,sources:next})}
          vpnMode={autoCfg.vpnMode} onVpnMode={next=>saveAutoConfig({...autoCfg,vpnMode:next})}
          vpnPick={autoCfg.vpnPick} onVpnPick={next=>saveAutoConfig({...autoCfg,vpnPick:next})}
          pinnedProxy={autoCfg.pinnedProxy} onPinnedProxy={next=>saveAutoConfig({...autoCfg,pinnedProxy:next})}
          summary={snap?.exitSummary} disabled={busy||autogenActive}/>

        <div className="form-actions" style={{marginTop:14}}>
          {!autogenActive&&autogen?.status!=='paused'&&<Button variant="primary" disabled={busy||!browser?.available||!activeMailReady} onClick={startAuto}><Play size={14}/>Start Auto Generate</Button>}
          {autogen?.status==='paused'&&<Button variant="primary" disabled={busy} onClick={()=>autoAction('autogen-resume')}><Play size={14}/>Resume</Button>}
          {autogen?.status==='running'&&<Button disabled={busy} onClick={()=>autoAction('autogen-pause')}><Pause size={14}/>Pause</Button>}
          {(autogenActive||autogen?.status==='paused')&&<Button disabled={busy} onClick={()=>autoAction('autogen-stop')}><Square size={14}/>Stop</Button>}
        </div>
      </section>

      <section className="section-block form-section">
        <div className="section-top"><div className="section-title"><Terminal size={18}/><h2>Events &amp; Outcome</h2></div></div>
        <div className="code-block text-xs" style={{maxHeight:220,overflow:'auto'}}>
          {autogen?.events?.length?autogen.events.slice(-40).map(ev=>`[${when(ev.ts)}] ${ev.message}`).join('\n'):'No Auto Generate events yet.'}
        </div>
      </section>
      {workerBoard}
    </div>;
  }

  return <div className="stack-lg">
    {banners}
    <section className="section-block form-section">
      <div className="section-top">
        <div className="section-title"><Wrench size={19}/><h2>Manual QwenWork Signup Runner</h2></div>
        <Badge state={manualMailReady?'healthy':'cooldown'}>
          {activeManualMail==='temptf'
            ?`temp.tf: ${tfProviders.join(', ')}`
            :activeManualMail==='tempmail_lol'
              ?(tempmailLolReady?`TempMail.lol v3${snap?.tempmailLol?.domain?` · ${snap.tempmailLol.domain}`:''}`:'TempMail.lol API key needed')
              :(domains.length?`Domains: ${domains.join(', ')}`:'No usable domains')}
        </Badge>
      </div>
      <p className="subtle">Launches one or more fingerprinted Chromium signup windows through your PolyGate routes, fills generated credentials and verification codes from {activeManualMail==='temptf'?'temp.tf':activeManualMail==='tempmail_lol'?'TempMail.lol v3':'your Cloudflare inbox'}, and pauses only if a captcha needs your click. Accounts auto-import directly into QwenWork Pool.</p>

      <div className="form-grid three">
        <Field label="Accounts to Generate"><input type="number" aria-label="Batch count" min={1} max={20} value={Number.isNaN(count)?'':count} disabled={busy} onChange={e=>setCount(e.target.valueAsNumber)}/></Field>
        <Field label="Concurrent Browsers"><input type="number" aria-label="Parallel browsers" min={1} max={5} value={Number.isNaN(concurrency)?'':concurrency} disabled={busy} onChange={e=>setConcurrency(e.target.valueAsNumber)}/></Field>
        <Field label="Timeout (minutes)"><input type="number" aria-label="Signup timeout" min={1} max={30} value={Number.isNaN(minutes)?'':minutes} disabled={busy} onChange={e=>setMinutes(e.target.valueAsNumber)}/></Field>
        <Field label="Email Source"><Select aria-label="Manual email source" value={activeManualMail} disabled={busy}
          onChange={v=>setMailProvider(parseMailProvider(v))}>
          <option value="cloudflare">Cloudflare Mail ({domains.length} domains)</option>
          <option value="temptf">temp.tf ({tfProviders.join(', ')})</option>
          <option value="tempmail_lol">TempMail.lol API v3{tempmailLolReady?'':' (API key needed)'}</option>
        </Select></Field>
        {useAutoCreds
          ?(activeManualMail==='cloudflare'&&<Field label="Mail Domain"><Select aria-label="Mail domain" value={domain} disabled={busy} onChange={setDomain}>
            <option value="">Rotate all domains ({domains.length})</option>
            {domains.map(d=><option key={d} value={d}>{d}</option>)}
          </Select></Field>)
          :<>
            <Field label="Email (optional)"><input type="email" aria-label="Signup email" placeholder="you@your-domain.com" value={email} disabled={busy} onChange={e=>setEmail(e.target.value)}/></Field>
            <Field label="Password (optional)"><input type="password" aria-label="Signup password" autoComplete="new-password" value={password} disabled={busy} onChange={e=>setPassword(e.target.value)}/></Field>
          </>}
      </div>

      <IpSourcesField sources={sources} onSources={setSources} vpnMode={vpnMode} onVpnMode={setVpnMode} vpnPick={vpnPick} onVpnPick={setVpnPick}
        pinnedProxy={proxy} onPinnedProxy={setProxy} summary={snap?.exitSummary} disabled={busy}/>

      <div style={{marginTop:12}}>
        <Toggle label="Auto-generate realistic name, email & password" detail={activeManualMail==='temptf'?'Allocates fresh addresses from temp.tf automatically; configure providers in Email setup.':activeManualMail==='tempmail_lol'?'Creates TempMail.lol v3 inboxes automatically using your saved API key.':'Uses your verified Cloudflare Mail domains automatically; disable to enter custom credentials above.'}
          checked={useAutoCreds} disabled={busy||(!manualMailReady&&!useAutoCreds)} onChange={v=>setAutoCreds(v)}/>
      </div>

      <div className="form-actions" style={{marginTop:14}}>
        <Button variant="primary" disabled={busy||!browser?.available||(sources.includes('pin')&&!proxy.trim())} onClick={startManual}>
          <Play size={14}/> Start Manual Signup ({Number.isNaN(count)?1:count})
        </Button>
        {runningCount>0&&<Button disabled={busy} onClick={()=>cancel()}><Square size={14}/> Stop All Workers</Button>}
      </div>
    </section>
    {workerBoard}
  </div>;
}
