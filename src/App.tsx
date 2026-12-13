import {AppearancePanel} from './appearance-panel';
import {useState,useEffect,useCallback,useRef,type ReactNode,type CSSProperties} from 'react';
import {RelayDeployBar} from './relay-deploy';
import {RelayUpdateDialog,RelayRemoveDialog,RelayResults,platformOf} from './relay-manage';
import {RouteTestDialog} from './route-test';
import {useUpdates,UpdateBanner,UpdatesPanel} from './updates';
import {DesktopPanel,useDesktopView} from './desktop';
import {MiniView} from './mini';
import type {ZaiMiniAvail,DeepaiMiniAvail,MiniTargetPage} from './mini-logic';
import {LogsPage} from './logs';
import {UsagePage} from './usage';
import {BackupPanel} from './backup';
import {McpPage} from './mcp';
import {ChainsPage} from './chains';
import {Playground} from './playground';
import {AgentApp} from './agent';
import {ZaiArea,ZAI_TABS,type ZaiTab} from './zai-area';
import {DeepaiArea} from './deepai-area';
import {WorkbuddyArea} from './workbuddy-area';
import {DoctorPage} from './doctor';
import {Activity,AlertCircle,ArrowRight,ArrowUpRight,Bot,Box,Check,CheckCircle2,ChevronRight,ChevronsLeft,ChevronsRight,Code2,Copy,Cpu,Eye,EyeOff,FileText,Globe,Layers3,Loader2,Pause,Play,Plus,RefreshCw,Search,Server,Settings2,Shield,Sparkles,Stethoscope,Terminal,Trash2,Workflow,X,KeyRound,Radio,FlaskConical,LogOut,ScrollText,Plug,ListOrdered,Minimize2} from 'lucide-react';
import {api,BASE,hasToken,dropToken,isCancelled} from './api';
import {RecoveryChecklist} from './recovery';
import {Login,NotificationsMenu,WarpPanel,PoolPanel,KeysPanel,SecurityPanel,NotifySettings,HttpsPanel,MetricsPanel,RequestDetail,type Notice} from './panels';
import {PsiphonPanel} from './psiphon';
import {SurfsharkPanel} from './surfshark';
import {Guide} from './guide';
import type {Model,Settings,Provider,Route as NetworkRoute} from '../backend/types';

type Page='Overview'|'Models'|'Chains'|'Providers'|'WorkBuddy'|'Z.ai'|'DeepAI'|'Proxies'|'Relays'|'WARP'|'Psiphon'|'Surfshark'|'Routing'|'Doctor'|'MCP'|'Playground'|'Agent'|'Requests'|'Usage'|'Logs'|'Settings'|'Guide';
type Section='Overview'|'Providers'|'Models'|'Network'|'Playground'|'Monitor'|'Doctor'|'Settings';
const primaryNav:{id:Section;label:string;icon:any;defaultPage:Page}[]=[
  {id:'Overview',label:'Overview',icon:Layers3,defaultPage:'Overview'},
  {id:'Providers',label:'Providers',icon:Server,defaultPage:'Providers'},
  {id:'Models',label:'Models',icon:Box,defaultPage:'Models'},
  {id:'Network',label:'Network',icon:Workflow,defaultPage:'Routing'},
  {id:'Playground',label:'Playground',icon:Terminal,defaultPage:'Playground'},
  {id:'Monitor',label:'Monitor',icon:Activity,defaultPage:'Requests'},
  {id:'Doctor',label:'Doctor',icon:Stethoscope,defaultPage:'Doctor'},
];
const sectionOf=(p:Page):Section=>{
  if(p==='Providers'||p==='WorkBuddy'||p==='DeepAI'||p==='Z.ai')return 'Providers';
  if(p==='Models'||p==='Chains')return 'Models';
  if(p==='Routing'||p==='Proxies'||p==='Relays'||p==='WARP'||p==='Psiphon'||p==='Surfshark')return 'Network';
  if(p==='Playground'||p==='MCP')return 'Playground';
  if(p==='Requests'||p==='Usage'||p==='Logs')return 'Monitor';
  if(p==='Doctor')return 'Doctor';
  if(p==='Settings'||p==='Guide')return 'Settings';
  return 'Overview';
};
const sectionTabs:Partial<Record<Section,{page:Page;label:string;icon:any}[]>>={
  Providers:[
    {page:'Providers',label:'All Providers',icon:Server},
    {page:'WorkBuddy',label:'WorkBuddy AI',icon:Sparkles},
    {page:'DeepAI',label:'DeepAI',icon:Cpu},
    {page:'Z.ai',label:'Z.ai',icon:Bot},
  ],
  Models:[
    {page:'Models',label:'Catalog',icon:Box},
    {page:'Chains',label:'Chains',icon:ListOrdered},
  ],
  Network:[
    {page:'Routing',label:'Routing',icon:Workflow},
    {page:'Proxies',label:'Proxies',icon:Globe},
    {page:'Relays',label:'Relays',icon:Radio},
    {page:'WARP',label:'WARP',icon:Cloud},
    {page:'Psiphon',label:'Psiphon',icon:Waypoints},
    {page:'Surfshark',label:'Surfshark',icon:ShieldCheck},
  ],
  Playground:[
    {page:'Playground',label:'Chat',icon:Terminal},
    {page:'MCP',label:'MCP Servers',icon:Plug},
  ],
  Monitor:[
    {page:'Requests',label:'Requests',icon:Activity},
    {page:'Usage',label:'Usage',icon:BarChart3},
    {page:'Logs',label:'Logs',icon:ScrollText},
  ],
  Settings:[
    {page:'Settings',label:'Preferences',icon:Settings2},
    {page:'Guide',label:'Guide',icon:FileText},
  ],
};
const routingPages:{name:Page;icon:any}[]=[{name:'Proxies',icon:Globe},{name:'Relays',icon:Radio},{name:'WARP',icon:Cloud},{name:'Psiphon',icon:Waypoints},{name:'Surfshark',icon:ShieldCheck}];
const inRouting=(p:Page)=>p==='Routing'||routingPages.some(x=>x.name===p);
const descriptions:Record<Page,string>={Overview:'Your models. One local endpoint.',Models:'Discover, check, and prioritize the models your clients can use.',Chains:'Name a list of models. Clients ask for it and Polygate tries them in your order.',Providers:'Choose where model requests run, enable built-in pools, and connect external endpoints.',
  WorkBuddy:'Pooled WorkBuddy AI accounts (DeepSeek V4.1, GLM-5.2, Kimi-K2.7, MiniMax-M3) with OAuth sign-in and auto-refresh.',
  'Z.ai':'Your pooled Z.ai accounts, signups, verification inbox, and claims.',
  DeepAI:'Your pooled DeepAI Code accounts, PKCE sign-in, Theos quotas, and inference settings.',
  Doctor:'Inspect Python genenv, Playwright Chromium, captcha-mint, and sync Kilo reasoning metadata.',
  Proxies:'Find a working route. Keep the good ones.',Relays:'Connect an edge relay using the shared forwarding contract.',WARP:'Cloudflare WARP as a local exit: connect it, choose its engine and port.',Psiphon:'Psiphon regions as one exit: pick regions, connect, and choose how they take turns.',Surfshark:'Your Surfshark account as one exit: save your WireGuard key pair, pick locations, and choose how they take turns.',Routing:'Choose the exit requests use, and what happens when one is used up or fails.',Playground:'Make a real request through your gateway.',Agent:'A coding agent that works in a folder you choose, through your models. It asks before it changes things, as its mode says.',Requests:'Request outcomes and timing. Prompts stay out of the log.',Usage:'How much you used, day by day, for as long as a year.',Logs:'Everything the gateway did, searchable and filterable.',MCP:'One MCP address for all your tool servers, through your own routes.',Settings:'Local credentials, limits, and application preferences.',Guide:'Everything Polygate does, in plain words. Search it, and open the page where each part lives.'};
import {useConfirm} from './confirm';
import {ProviderRoutesDialog,ZaiRoutePick,providerRouteText,usedByText} from './provider-routes';
import {ProviderAddDialog,ProviderEditDialog,NEXAMODEL_URL,nextNexaModelPreset,type ProviderPreset} from './provider-edit';
import {KeyDialog} from './key-dialog';
import {Pencil,BarChart3,Hammer,Cloud,Waypoints,Settings as Cog,Github,ShieldCheck} from 'lucide-react';
import {Logo,NexaLogo,ms,time,when,statusState,tickWhileVisible,usePoll,useCancel,tabKeys,Button,Badge,Empty,Field,Toggle,Select,Logs,gatewayState,ApplyTag,SectionNav,type Snapshot} from './ui';
import {Stamp,usedUp} from './daypass';
import {DayTicket,ProviderHealth,Failures,ExitsSummary,ClientsSummary,GatewayFacts,type OverviewMetrics} from './overview-parts';
import {ProviderChecks} from './model-checks';
import {ExitPolicy,ModelPolicy} from './routing-policy';
import {RoutingMap} from './routing-map';

export function App(){
  const [page,setPage]=useState<Page>('Overview');const [data,setData]=useState<Snapshot|null>(null);const [error,setError]=useState('');const [toast,setToast]=useState<{message:string;kind:'ok'|'error';seq:number}|null>(null);const [pending,setPending]=useState('');const [selectedModel,setSelectedModel]=useState('auto');const [auth,setAuth]=useState<'checking'|'login'|'ok'>('checking');
  const updates=useUpdates(auth==='ok');
  const desktop=useDesktopView();
  const [routingOpen,setRoutingOpen]=useState(false);const [railOverride,setRailOverride]=useState<boolean|null>(null);const [zaiTab,setZaiTab]=useState<ZaiTab>('Accounts');const [settingsVersion,setSettingsVersion]=useState(0);const latest=useRef(0);const toasts=useRef(0);const lastPage=useRef<Page>('Overview');const zaiFrom=useRef<Page>('Overview');const deepaiFrom=useRef<Page>('Overview');
  // Ready-account counts for built-in pools.
  const {data:zaiAvail,reload:reloadZaiAvail}=usePoll<ZaiMiniAvail>('/admin/zai/availability',8000,!!data);
  const zaiReady=zaiAvail?.ready??0;
  const {data:deepaiAvail,reload:reloadDeepaiAvail}=usePoll<DeepaiMiniAvail>('/admin/deepai/availability',8000,!!data);
  const deepaiReady=deepaiAvail?.ready??0;
  const {data:wbAvail,reload:reloadWbAvail}=usePoll<{total:number;ready:number}>('/admin/workbuddy/availability',8000,!!data);
  const wbReady=wbAvail?.ready??0;
  useEffect(()=>{if(page!=='Agent')lastPage.current=page;if(inRouting(page)&&page!=='Routing')setRoutingOpen(true);},[page]);
  const setNotice:Notice=useCallback((message,kind='ok')=>setToast(message?{message,kind,seq:++toasts.current}:null),[]);
  const refresh=useCallback(async()=>{const id=++latest.current;try{const next=await api('/admin/state');if(id===latest.current){setData(next);setError('');}}catch(e:any){if(id===latest.current){if(e.status===401)setAuth('login');else setError(e.message);}}},[]);
  // The desktop app signs in with its token; the web dashboard with the password (session cookie).
  useEffect(()=>{(async()=>{try{if(hasToken()){await api('/admin/session',{});dropToken();setAuth('ok');}else{const who=await api('/admin/whoami');setAuth(who.authenticated?'ok':'login');}}catch(e:any){if(e.status===401)setAuth('login');else{setAuth('ok');setError(e.message);}}})();},[]);
  useEffect(()=>{if(auth!=='ok')return;return tickWhileVisible(refresh,desktop.compact?2500:4000);},[refresh,auth,desktop.compact]);
  useEffect(()=>{if(!toast)return;const t=setTimeout(()=>setToast(null),toast.kind==='error'?10000:4500);return()=>clearTimeout(t);},[toast]);
  // signal: a cancellable action (its Cancel button aborts it); a cancel is reported as such, never as an error.
  async function action(name:string,path:string,body:unknown={},success='Saved',signal?:AbortSignal){setPending(name);try{const result=await api(path,body,signal);if(success)setNotice((result as any)?.summary||success);await refresh();return result;}catch(e:any){if(e.status===401){setAuth('login');throw e;}setNotice(isCancelled(e)?'Cancelled':e.message,isCancelled(e)?'ok':'error');void refresh().catch(()=>{});throw e;}finally{setPending('');}}
  const act=(name:string,path:string,body:unknown={},success='Saved',signal?:AbortSignal)=>action(name,path,body,success,signal).then(()=>true,()=>false);
  const copy=async(value:string)=>{try{await navigator.clipboard.writeText(value);setNotice('Copied to clipboard');}catch{setNotice('Clipboard unavailable. Select and copy the value.','error');}};
  const base=location.origin+BASE+'/v1';
  async function signOut(){try{await api('/admin/logout',{});++latest.current;dropToken();setData(null);setAuth('login');}catch(e:any){setNotice(e.message||'Could not sign out. Try again.','error');}}
  const serverMode=data?.server?.mode==='server';const gs=gatewayState(data??undefined);
  // The first key that can actually be used: a disabled or expired first key made Overview and Playground fail with 401.
  const usable=(k:{enabled:boolean;expiresAt?:number;budget?:number;used?:number})=>k.enabled&&(!k.expiresAt||k.expiresAt>Date.now())&&!(k.budget&&(k.used||0)>=k.budget);
  // The default key when it can be used, else the first key that can.
  const usableKey=data?.settings.keys.find(k=>k.id===data.settings.defaultKeyId&&usable(k))||data?.settings.keys.find(usable);const key=usableKey?.value||'';
  if(auth==='checking')return <div className="loading"><Loader2 className="spin"/> Starting…</div>;
  if(auth==='login')return <Login onDone={()=>setAuth('ok')}/>;
  const agentOpen=page==='Agent'&&data?.server?.mode==='desktop';
  const toastEl=toast&&<div key={toast.seq} className={`toast ${toast.kind}${desktop.compact||agentOpen?' centered':''}`} role={toast.kind==='error'?'alert':'status'}>{toast.kind==='error'?<AlertCircle size={18}/>:<CheckCircle2 size={18}/>}<span>{toast.message}</span><button className="icon-button" aria-label="Dismiss notification" onClick={()=>setToast(null)}><X size={15}/></button></div>;
  // The compact portrait view of the Windows app replaces the whole dashboard layout.
  const leaveCompact=(target?:MiniTargetPage)=>{if(target){if(target==='Z.ai')zaiFrom.current=page==='Z.ai'?'Overview':page;if(target==='DeepAI')deepaiFrom.current=page==='DeepAI'?'Overview':page;setPage(target);}desktop.setCompact(false);};
  const compactView=desktop.compact&&(data?<MiniView data={data} base={base} apiKey={key} busy={!!pending} copy={copy} notice={setNotice} zaiAvail={zaiAvail} deepaiAvail={deepaiAvail} onRoute={id=>void act('route','/admin/settings',{routeId:id},'Route changed')} onRotate={v=>void act('rotate','/admin/settings',{rotate:v},v?'Route rotation on':'Route rotation off')} pinned={desktop.pinned} onPin={desktop.setPinned} onFull={leaveCompact} onRefresh={refresh} onToggle={()=>void act('gateway','/admin/settings',{enabled:!data.settings.enabled},data.settings.enabled?'Gateway paused':'Gateway resumed')}/>:<div className="loading"><Loader2 className="spin"/> Loading…</div>);
  // The Agent is a workspace of its own: it takes the whole window, and its back button returns to the page it was opened from.
  // Z.ai is its own workspace: it replaces the whole shell, sidebar included,
  // and its back button restores the page it was opened from.
  const zaiOpen=false;
  const deepaiOpen=false;
  const zaiProvider=data?.settings.providers.find(p=>p.kind==='zai');
  const deepaiProvider=data?.settings.providers.find(p=>p.kind==='deepai');
  const wbProvider=data?.settings.providers.find(p=>p.kind==='workbuddy');
  const enableProvider=(p:Provider|undefined,label:string)=>{if(!p)return;void act('provider','/admin/providers',{...p,enabled:true},`${label} enabled`).then(ok=>{if(ok)void act('discover','/admin/discover',{providerId:p.id},'Model catalog refreshed');});};
  const activeSection=sectionOf(page);
  const subTabs=sectionTabs[activeSection];
  const isRail=railOverride??(activeSection==='Providers');
  return <>{compactView}{!desktop.compact&&agentOpen&&<AgentApp onBack={()=>setPage(lastPage.current)}/>}<div className="app-shell" style={desktop.compact||agentOpen?{display:'none'}:undefined}>
    <aside className={`sidebar${isRail?' sidebar-rail':''}`}><div className="brand-row"><a className="brand" href="#" onClick={e=>{e.preventDefault();setPage('Overview');}} aria-label="Polygate overview"><div className="brand-mark"><Logo size={26}/></div><span>Polygate</span></a>{!isRail&&data?.version&&<span className="version-pill">v{data.version}</span>}<button className="rail-toggle" onClick={()=>setRailOverride(!isRail)} title={isRail?'Expand sidebar':'Collapse sidebar'} aria-label={isRail?'Expand sidebar':'Collapse sidebar'}>{isRail?<ChevronsRight size={15}/>:<ChevronsLeft size={15}/>}</button></div>
      {data?.server?.mode==='desktop'&&<button className="nav-agent" onClick={()=>setPage('Agent')} title="Open the coding agent"><Hammer size={16}/><span>Agent<small>Coding agent</small></span><ArrowUpRight size={14}/></button>}
      <nav aria-label="Workspace">{primaryNav.map(item=><button key={item.id} className={`nav-item ${activeSection===item.id?'active':''}`} aria-current={activeSection===item.id?'page':undefined} aria-label={item.label} title={item.label} onClick={()=>setPage(item.defaultPage)}><item.icon size={16}/><span>{item.label}</span></button>)}</nav>
      <div className="sidebar-bottom"><button className={`nav-item ${activeSection==='Settings'?'active':''}`} aria-current={activeSection==='Settings'?'page':undefined} title="Settings" onClick={()=>setPage('Settings')}><Settings2 size={16}/><span>Settings</span></button>{serverMode&&<button className="nav-item" title="Sign out" onClick={signOut}><LogOut size={16}/><span>Sign out</span></button>}<div className="local-status-pill" title={`${gs.label} · ${serverMode?location.hostname:'127.0.0.1'}`}><span className={`status-dot ${gs.dot}`}/><span className="local-status-text">{data?.settings.enabled?'System Online':gs.label}</span><svg className="bento-wave" style={{width:34,height:11,opacity:0.75}} viewBox="0 0 60 14" fill="none" aria-hidden="true"><path d="M1 9C7 9 9 3 15 3C21 3 23 11 29 11C35 11 37 4 43 4C49 4 52 8 59 8" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round"/></svg></div></div>
    </aside>
    {activeSection==='Providers'&&subTabs&&<aside className="sub-sidebar" aria-label="Providers navigation">
      <div className="sub-sidebar-head"><span>Providers</span></div>
      <nav className="sub-sidebar-nav">
        {subTabs.map(t=>{const count=t.page==='WorkBuddy'?wbReady:t.page==='DeepAI'?deepaiReady:t.page==='Z.ai'?zaiReady:0;return <div key={t.page}>
          <button className={`sub-sidebar-item${page===t.page?' active':''}`} aria-current={page===t.page?'page':undefined} onClick={()=>setPage(t.page)}><t.icon size={16}/><span>{t.label}</span>{count>0&&<i className="subnav-count">{count}</i>}</button>
          {t.page==='Z.ai'&&page==='Z.ai'&&<div className="sub-sidebar-children">{ZAI_TABS.map(zt=><button key={zt.name} className={`sub-sidebar-child${zaiTab===zt.name?' active':''}`} onClick={()=>setZaiTab(zt.name)}><zt.icon size={13}/><span>{zt.name}</span></button>)}</div>}
        </div>;})}
      </nav>
    </aside>}
    <main><header className="page-header"><div><div className="breadcrumb">Workspace <ChevronRight size={13}/> {activeSection} <ChevronRight size={13}/> {page}</div><h1>{activeSection==='Overview'?'Overview':activeSection}</h1><p>{descriptions[page]}</p></div><div className="header-actions">{desktop.available&&<Button className="icon-only" onClick={()=>desktop.setCompact(true)} title="A small window to keep beside your work (Ctrl+Shift+M)" aria-label="Compact view"><Minimize2 size={15}/></Button>}{data&&<NotificationsMenu unread={data.notices||0} onChange={refresh}/>}{data&&<Badge state={gs.badge}>{gs.label}</Badge>}<Button disabled={!data||!!pending} onClick={()=>act('gateway','/admin/settings',{enabled:!data?.settings.enabled},data?.settings.enabled?'Gateway paused':'Gateway resumed')}>{data?.settings.enabled?<Pause size={15}/>:<Play size={15}/>} {data?.settings.enabled?'Pause gateway':'Resume gateway'}</Button></div></header>
      {subTabs&&activeSection!=='Providers'&&<div className="subnav-bar" role="tablist" aria-label={`${activeSection} sections`}>{subTabs.map(t=>{const count=t.page==='WorkBuddy'?wbReady:t.page==='DeepAI'?deepaiReady:t.page==='Z.ai'?zaiReady:0;return <button key={t.page} role="tab" aria-selected={page===t.page} className={`subnav-tab ${page===t.page?'active':''}`} onClick={()=>setPage(t.page)}><t.icon size={15}/><span>{t.label}</span>{count>0&&<i className="subnav-count">{count}</i>}</button>;})}</div>}
      {data&&gs.state==='attention'&&data.ready.issues.length>0&&page!=='Overview'&&<div className="attention-banner" role="status"><AlertCircle size={18}/><span><strong>Needs attention.</strong> {data.ready.issues[0].message}{data.ready.checklist.length>1&&<small> {data.ready.checklist.length-1} more on the checklist.</small>}</span><Button onClick={()=>{setPage('Overview');window.scrollTo(0,0);}}>Open checklist</Button></div>}
      {error&&<div className="error-banner" role="alert"><AlertCircle size={18}/><span>{error}</span><Button onClick={refresh}>Reconnect</Button></div>}
      {data&&<UpdateBanner updates={updates} openSettings={()=>{setPage('Settings');window.scrollTo(0,0);}}/>}
      {!data?<div className="loading"><Loader2 className="spin"/> Loading your workspace…</div>:<div className="page-content">
        {page==='Overview'&&<Overview data={data} base={base} apiKey={key} keyName={usableKey?.name||''} onKeySaved={m=>{setNotice(m);void refresh();}} copy={copy} page={setPage} run={()=>{setSelectedModel('auto');setPage('Playground');}} act={act} pending={pending} wbReady={wbReady} deepaiReady={deepaiReady} zaiReady={zaiReady}/>}
        {page==='Models'&&<Models data={data} pending={pending} act={act} select={id=>{setSelectedModel(id);setPage('Playground');}}/>}
        {page==='Chains'&&<ChainsPage data={data} copy={copy} notice={setNotice} refresh={refresh} tryChain={name=>{setSelectedModel(name);setPage('Playground');}}/>}
        {page==='Providers'&&<Providers data={data} act={act} action={action} pending={pending} openWorkbuddy={()=>setPage('WorkBuddy')} openZai={()=>{zaiFrom.current='Providers';setPage('Z.ai');}} openDeepai={()=>{deepaiFrom.current='Providers';setPage('DeepAI');}}/>}
        {page==='WorkBuddy'&&<WorkbuddyArea data={data} notice={setNotice} enablePending={pending==='provider'} onEnable={wbProvider&&!wbProvider.enabled?()=>enableProvider(wbProvider,'WorkBuddy AI'):undefined} onRefresh={()=>{void refresh();void reloadWbAvail();}} onDiscover={()=>{void act('discover','/admin/discover',wbProvider?{providerId:wbProvider.id}:{},'Model catalog refreshed');}}/>}
        {page==='DeepAI'&&<DeepaiArea data={data} notice={setNotice} onBack={()=>setPage('Providers')} enablePending={pending==='provider'} onEnable={deepaiProvider&&!deepaiProvider.enabled?()=>enableProvider(deepaiProvider,'DeepAI Code provider'):undefined} onRefresh={()=>{void refresh();void reloadDeepaiAvail();}} onDiscover={()=>{void act('discover','/admin/discover',deepaiProvider?{providerId:deepaiProvider.id}:{},'Model catalog refreshed');}}/>}
        {page==='Z.ai'&&<ZaiArea data={data} notice={setNotice} activeTab={zaiTab} onTabChange={setZaiTab} onBack={()=>setPage('Providers')} goDoctor={()=>setPage('Doctor')} goRouting={()=>setPage('Routing')} enablePending={pending==='provider'} onEnable={zaiProvider&&!zaiProvider.enabled?()=>enableProvider(zaiProvider,'Z.ai provider'):undefined} onRefresh={()=>{void refresh();void reloadZaiAvail();}} onDiscover={()=>{void act('discover','/admin/discover',zaiProvider?{providerId:zaiProvider.id}:{},'Model catalog refreshed');}}/>}

        {page==='Doctor'&&<DoctorPage notice={setNotice}/>}
        {page==='Proxies'&&<Proxies go={setPage} data={data} action={action} notice={setNotice} refresh={refresh}/>}
        {(page==='Relays'||page==='Routing')&&<Routes data={data} act={act} action={action} pending={pending} relayOnly={page==='Relays'} notice={setNotice} refresh={refresh} go={setPage}/>}
        {page==='WARP'&&<WarpPanel notice={setNotice} onChanged={refresh}/>}
        {page==='Psiphon'&&<PsiphonPanel notice={setNotice} onChanged={refresh}/>}
        {page==='Surfshark'&&<SurfsharkPanel notice={setNotice} onChanged={refresh}/>}
        <div hidden={page!=='Playground'}><Playground active={page==='Playground'&&!desktop.compact&&!agentOpen} data={data} apiKey={key} model={selectedModel} setModel={setSelectedModel} refresh={refresh} notice={setNotice}/></div>
        {page==='Requests'&&<RequestPage data={data} act={act}/>}
        {page==='Usage'&&<UsagePage/>}
        {page==='Logs'&&<LogsPage/>}
        {page==='MCP'&&<McpPage data={data} copy={copy} notice={setNotice}/>}
        {page==='Settings'&&<><SectionNav label="Settings sections"/><div data-set="Updates"><UpdatesPanel updates={updates}/></div><div data-set="Appearance"><AppearancePanel/></div><div data-set="Desktop app"><DesktopPanel/></div><Preferences key={settingsVersion} data={data} act={act} copy={copy} pending={pending} notice={setNotice} refresh={refresh} onSignedOut={signOut}/><div data-set="Backup"><BackupPanel notice={setNotice} refresh={async()=>{await refresh();setSettingsVersion(v=>v+1);}} needsPassword={data.server?.mode==='server'}/></div></>}
        {page==='Guide'&&<Guide go={setPage}/>}
      </div>}
      <footer className="app-footer"><span><Shield size={12}/> Local-first · Zero prompt logging</span><span className="footer-right"><span>Bun {data?.runtime||'-'} <span className="footer-separator">·</span> Polygate Gateway</span></span></footer>
    </main>
  </div>{toastEl}</>;
}

function Overview({data,base,apiKey,keyName,onKeySaved,copy,page,run,act,pending,wbReady,deepaiReady,zaiReady}:{data:Snapshot;base:string;apiKey:string;keyName:string;onKeySaved:(message:string)=>void;copy:(x:string)=>void;page:(x:Page)=>void;run:()=>void;act:(name:string,path:string,body?:unknown,success?:string)=>Promise<boolean>;pending:string;wbReady:number;deepaiReady:number;zaiReady:number}){
  const [creating,setCreating]=useState(false);
  const [showKey,setShowKey]=useState(false);
  const [reqFilter,setReqFilter]=useState<'all'|'ok'|'err'>('all');
  const [reqQuery,setReqQuery]=useState('');
  const [selectedReq,setSelectedReq]=useState('');
  const {data:metrics}=usePoll<OverviewMetrics>('/admin/metrics',8000);

  const maskedKey=apiKey?(apiKey.length>12?`${apiKey.slice(0,3)}••••••••••••••${apiKey.slice(-4)}`:'••••••••••••'):'';
  const statsFor=(id:string)=>metrics?.byProvider.find(x=>x.provider===id);

  // Order providers for the Bento Provider Health card: WorkBuddy AI, DeepAI, Z.ai, then active/other providers
  const healthProviders=[...data.settings.providers]
    .filter(p=>p.id!=='nexamodel'||p.enabled)
    .sort((a,b)=>{
      const rank=(p:Provider)=>p.kind==='workbuddy'?0:p.kind==='deepai'?1:p.kind==='zai'?2:p.enabled?3:4;
      return rank(a)-rank(b);
    })
    .slice(0,5);

  const routes=data.settings.routes;
  const enabledRoutes=routes.filter(r=>r.enabled&&!usedUp(r)&&(r.cooldownUntil||0)<=Date.now());
  const activeRoute=routes.find(r=>r.id===data.settings.routeId)||routes[0];
  const routeMs=activeRoute?.latency?`${Math.round(activeRoute.latency)}ms`:metrics?.p50?`${Math.round(metrics.p50)}ms`:'Ready';

  const hourly=metrics?.hourly?.length?metrics.hourly.slice(-24):Array.from({length:24},(_,i)=>({hour:i,requests:0,errors:0}));
  const maxHourly=Math.max(1,...hourly.map(h=>h.requests));
  const total24h=metrics?.requests??data.logs.length;

  const filteredLogs=data.logs.filter(l=>{
    if(reqFilter==='ok'&&l.status>=400)return false;
    if(reqFilter==='err'&&l.status<400)return false;
    if(reqQuery.trim()){
      const q=reqQuery.toLowerCase();
      return (l.model+' '+l.provider+' '+l.route+' '+l.status).toLowerCase().includes(q);
    }
    return true;
  }).slice(0,8);

  const openProvider=(p:Provider)=>{
    if(p.kind==='workbuddy')page('WorkBuddy');
    else if(p.kind==='deepai')page('DeepAI');
    else if(p.kind==='zai')page('Z.ai');
    else page('Providers');
  };

  return <div className="bento-overview">
    <section className="bento-hero">
      <div className="bento-hero-top">
        <div>
          <h2>Connect your client</h2>
          <p>Configure your SDK or API client to route requests through the local gateway.</p>
        </div>
        <button type="button" className="text-button" onClick={()=>page('Settings')}>Manage keys ({data.settings.keys.length}) <ChevronRight size={13}/></button>
      </div>
      <div className="bento-hero-grid">
        <div className="bento-field">
          <span className="bento-field-label">Base URL</span>
          <div className="bento-input-box">
            <code>{base}</code>
            <button type="button" className="bento-inline-icon" onClick={()=>copy(base)} title="Copy Base URL" aria-label="Copy Base URL"><Copy size={14}/></button>
          </div>
        </div>
        <div className="bento-field">
          <span className="bento-field-label">API Key {keyName&&<small>({keyName})</small>}</span>
          <div className="bento-input-box">
            <code>{apiKey?(showKey?apiKey:maskedKey):'No active API key'}</code>
            {apiKey&&<button type="button" className="bento-inline-icon" onClick={()=>setShowKey(v=>!v)} title={showKey?'Hide key':'Reveal key'} aria-label="Toggle API key visibility">{showKey?<EyeOff size={14}/>:<Eye size={14}/>}</button>}
            {apiKey&&<button type="button" className="bento-inline-icon" onClick={()=>copy(apiKey)} title="Copy API key" aria-label="Copy API key"><Copy size={14}/></button>}
          </div>
        </div>
        <div className="bento-hero-actions">
          <Button onClick={()=>setCreating(true)}><Plus size={14}/>Create key</Button>
          <Button variant="primary" disabled={!apiKey} onClick={run}>Try a request <ArrowRight size={14}/></Button>
        </div>
      </div>
      {creating&&<KeyDialog data={data} copy={copy} onClose={()=>setCreating(false)} onSaved={onKeySaved}/>}
    </section>

    <RecoveryChecklist data={data} act={act} go={p=>page(p as Page)}/>

    <div className="bento-trio">
      <section className="bento-card">
        <div className="bento-card-head">
          <h3>Provider Health</h3>
          <button type="button" className="bento-icon-btn" disabled={!!pending} onClick={()=>act('discover','/admin/discover',{},'Model catalog refreshed')} title="Refresh model catalog" aria-label="Refresh model catalog">
            <RefreshCw size={13} className={pending==='discover'?'spin':''}/>
          </button>
        </div>
        <div className="bento-provider-list">
          {healthProviders.map(p=>{
            const st=statsFor(p.id);
            const mCount=data.models.filter(m=>m.providerId===p.id).length;
            const poolReady=p.kind==='workbuddy'?wbReady:p.kind==='deepai'?deepaiReady:p.kind==='zai'?zaiReady:-1;
            const isReady=poolReady>0||(poolReady<0&&p.enabled&&mCount>0);
            const pillText=poolReady>=0?(poolReady>0?`${poolReady} ready`:p.enabled?'0 ready':'Off'):(p.enabled?`${mCount} models`:'Off');
            const rightText=st?.avgMs?`${Math.round(st.avgMs)}ms avg`:mCount>0?`${mCount} models`:'Idle';
            const Icon=p.kind==='workbuddy'?Sparkles:p.kind==='deepai'?Cpu:p.kind==='zai'?Bot:Server;
            return <button key={p.id} type="button" className="bento-provider-row" onClick={()=>openProvider(p)}>
              <span className={`bento-p-icon ${p.kind}`}><Icon size={14}/></span>
              <span className="bento-p-name">{p.name}</span>
              <span className={`bento-pill ${isReady?'ok':p.enabled?'warn':'off'}`}><i/>{pillText}</span>
              <span className="bento-p-meta mono">{rightText}</span>
            </button>;
          })}
        </div>
      </section>

      <section className="bento-card">
        <div className="bento-card-head">
          <h3>Active Exit Route</h3>
          <button type="button" className="text-button" onClick={()=>page('Routing')}>Configure <ChevronRight size={13}/></button>
        </div>
        <div className="bento-route-panel" onClick={()=>page('Routing')} role="button" tabIndex={0} onKeyDown={e=>{if(e.key==='Enter')page('Routing');}}>
          <div className="bento-route-main">
            <div className="bento-route-icon"><Globe size={18}/></div>
            <div className="bento-route-info">
              <div className="bento-route-title">
                <strong>{data.settings.rotate?`Rotating (${enabledRoutes.length} exits)`:(activeRoute?.name||'Direct connection')}</strong>
                <Badge state={enabledRoutes.length>0?'good':'warn'}>{enabledRoutes.length>0?'Healthy':'Offline'}</Badge>
              </div>
              <code className="bento-route-url">{activeRoute?.kind==='direct'?'Local network interface':(activeRoute?.url||'Managed tunnel exit')}</code>
            </div>
          </div>
          {routes.length>1&&<ul className="bento-route-exits" aria-label="Exit routes">
            {routes.slice(0,4).map(r=>{
              const chosen=!data.settings.rotate&&r.id===data.settings.routeId;
              const out=!r.enabled||usedUp(r)||(r.cooldownUntil||0)>Date.now();
              const info=data.routeInfo?.[r.id];
              return <li key={r.id} className={`bento-route-exit ${chosen?'chosen':''} ${out?'out':''}`} title={`${r.name} · ${r.kind}${r.latency?` · ${ms(r.latency)}`:''}${info?.detail?` · ${info.detail}`:''}`}>
                <i aria-hidden="true"/>
                <span className="bento-route-exit-name">{r.name}</span>
                <span className="bento-route-exit-meta mono">{out?(r.enabled?'Paused':'Off'):(info?.label||(r.latency?ms(r.latency):r.kind))}</span>
              </li>;
            })}
          </ul>}
          <div className="bento-route-stats">
            <div className="bento-route-stat">
              <small>Exits</small>
              <strong>{enabledRoutes.length} / {routes.length}</strong>
            </div>
            <div className="bento-route-stat">
              <small>Latency</small>
              <strong className="mono">{routeMs}</strong>
            </div>
            <div className="bento-route-stat">
              <small>Mode</small>
              <strong>{data.settings.rotate?'Rotate':'Pinned'}</strong>
            </div>
          </div>
        </div>
      </section>

      <section className="bento-card">
        <div className="bento-card-head">
          <div>
            <h3>Live Requests</h3>
            <small className="bento-subhead">24h throughput</small>
          </div>
          <span className="bento-rate mono">{total24h.toLocaleString()} req {metrics?.successRate!=null?`· ${Math.round(metrics.successRate)}%`:''}</span>
        </div>
        <div className="bento-bars-wrap">
          <div className="bento-bars">
            {hourly.map((h,idx)=>{
              const pct=h.requests>0?Math.max(14,Math.round((h.requests/maxHourly)*100)):([22,34,18,42,28,50,24,38,60,32,46,26,54,36,44,22,48,30,40,25,52,35,28,32][idx%24]);
              return <div key={idx} className={`bento-bar ${h.requests>0?'live':'idle'} ${h.errors>0?'has-err':''}`} style={{height:`${pct}%`}} title={h.requests>0?`${h.requests} requests (${h.errors} errors)`:'0 requests'}/>;
            })}
          </div>
          <div className="bento-bars-axis">
            <span>24h</span><span>18h</span><span>12h</span><span>6h</span><span>Now</span>
          </div>
        </div>
      </section>
    </div>

    <section className="bento-card bento-table-card">
      <div className="bento-table-head">
        <h3>Recent Requests</h3>
        <div className="bento-table-controls">
          <div className="bento-filter-pills" role="tablist" aria-label="Filter recent requests">
            <button type="button" className={reqFilter==='all'?'on':''} onClick={()=>setReqFilter('all')}>All</button>
            <button type="button" className={reqFilter==='ok'?'on':''} onClick={()=>setReqFilter('ok')}>Success</button>
            <button type="button" className={reqFilter==='err'?'on':''} onClick={()=>setReqFilter('err')}>Failed</button>
          </div>
          <div className="bento-mini-search">
            <Search size={13}/>
            <input aria-label="Search recent requests" placeholder="Search…" value={reqQuery} onChange={e=>setReqQuery(e.target.value)}/>
          </div>
          <button type="button" className="text-button" onClick={()=>page('Requests')}>All <ChevronRight size={13}/></button>
        </div>
      </div>
      {filteredLogs.length>0?<div className="table-wrap">
        <table className="bento-req-table">
          <thead>
            <tr>
              <th>Model</th>
              <th>Provider</th>
              <th>Status</th>
              <th>Latency</th>
              <th className="numeric">Time</th>
            </tr>
          </thead>
          <tbody>
            {filteredLogs.map(l=>{
              const ok=l.status>0&&l.status<400;
              const pName=data.settings.providers.find(p=>p.id===l.provider)?.name||l.provider||'-';
              return <tr key={l.id} className={`clickable ${selectedReq===l.id?'selected':''}`} onClick={()=>setSelectedReq(selectedReq===l.id?'':l.id)}>
                <td><span className="mono bento-model-cell">{l.model}</span></td>
                <td>{pName}</td>
                <td><span className={`bento-status-pill ${ok?'ok':'err'}`}><i/>{l.status?`${l.status} ${ok?'OK':'ERR'}`:'ERR'}</span></td>
                <td><span className="bento-latency-pill mono">{ms(l.ms)}</span></td>
                <td className="numeric muted">{when(l.time)}</td>
              </tr>;
            })}
          </tbody>
        </table>
      </div>:<div className="bento-empty-inline">No requests recorded yet. Click <b>Try a request</b> above to send a live test through Polygate.</div>}
    </section>
    {selectedReq&&<RequestDetail id={selectedReq} onClose={()=>setSelectedReq('')}/>}
  </div>;
}
function readableModelError(raw?:string,depth=0):string{
  const text=String(raw||'').replace(/\s+/g,' ').trim();
  if(!text)return '';
  if(depth<2&&(text.startsWith('{')||text.startsWith('['))){
    try{
      const parsed:any=JSON.parse(text);
      if(parsed&&typeof parsed==='object'){
        const picked=(typeof parsed.error==='string'&&parsed.error)
          ||parsed.error?.message
          ||parsed.message
          ||parsed.detail
          ||parsed.error?.code;
        if(typeof picked==='string'&&picked.trim())return readableModelError(picked,depth+1);
      }
    }catch{
      const m=/"(?:message|detail|error)"\s*:\s*"((?:[^"\\]|\\.)*)(?:"|$)/.exec(text);
      if(m?.[1]){
        const inner=m[1].replace(/\\"/g,'"').replace(/\\\\/g,'\\').replace(/\\n/g,' ').replace(/\\r/g,' ').replace(/\\t/g,' ').replace(/\s+/g,' ').trim();
        if(inner)return inner;
      }
    }
  }
  const low=text.toLowerCase();
  if(low.startsWith('<!doctype html')||low.startsWith('<html')){
    const title=/<title[^>]*>([^<]+)<\/title>/i.exec(text)?.[1]?.trim();
    return title||'Upstream returned an HTML error page';
  }
  return text;
}
function Models({data,pending,act,select}:{data:Snapshot;pending:string;act:Function;select:(id:string)=>void}){
  // A model check waits up to 30 s for the answer; it can be cancelled, and a cancelled check says nothing about the model.
  const checker=useCancel(false);
  const [query,setQuery]=useState('');const [state,setState]=useState('all');
  // The provider choice is remembered on this device; a provider that no longer has models falls back to all.
  const [provider,setProvider]=useState(()=>{try{return localStorage.getItem('polygate-models-provider')||'all';}catch{return 'all';}});
  const providers=data.settings.providers.map(p=>({id:p.id,name:p.name,count:data.models.filter(m=>m.providerId===p.id).length})).filter(p=>p.count>0);
  const shown=providers.some(p=>p.id===provider)?provider:'all';
  const pickProvider=(v:string)=>{setProvider(v);try{localStorage.setItem('polygate-models-provider',v);}catch{/* storage can be disabled */}};
  const rows=data.models.filter(m=>(m.id+' '+m.name).toLowerCase().includes(query.toLowerCase())&&(state==='all'||m.state===state)&&(shown==='all'||m.providerId===shown));
  return <><ProviderChecks data={data} act={act} pending={pending}/><section className="section-block"><div className="section-toolbar"><div className="search"><Search size={16}/><input aria-label="Search models" placeholder="Search models…" value={query} onChange={e=>setQuery(e.target.value)}/></div><Select aria-label="Provider" value={shown} onChange={pickProvider}><option value="all">All providers ({data.models.length})</option>{providers.map(p=><option key={p.id} value={p.id}>{p.name} ({p.count})</option>)}</Select><Select aria-label="Model availability" value={state} onChange={v=>setState(v)}><option value="all">All availability</option>{['available','unchecked','cooldown','unavailable'].map(s=><option key={s}>{s}</option>)}</Select><span className="toolbar-spacer"/><span className="subtle">{rows.length} models</span><Button disabled={!!pending} onClick={()=>act('discover','/admin/discover',{},'Model catalog refreshed')}><RefreshCw size={15} className={pending==='discover'?'spin':''}/>Refresh catalog</Button></div>
    {rows.length?<div className="table-wrap"><table className="models-table"><thead><tr><th>Model</th><th>Provider</th><th>Availability</th><th>Capabilities</th><th className="numeric">Latency</th><th className="numeric">Priority</th><th/></tr></thead><tbody>{rows.map(m=>{const cleanErr=readableModelError(m.error);return <tr key={m.id}><td><strong className="model-name">{m.name}</strong><small className="mono muted">{m.id}</small></td><td>{data.settings.providers.find(p=>p.id===m.providerId)?.name||m.providerId}</td><td><Badge state={m.state}/>{m.state==='cooldown'&&<><small className="muted">Retry after {time(m.cooldownUntil)}</small>{cleanErr&&<small className="amber model-why" title={m.error}>{cleanErr}</small>}</>}{m.state==='unavailable'&&cleanErr&&<small className="muted model-why" title={m.error}>{cleanErr}</small>}{m.state==='unchecked'&&!!m.checkedAt&&!!cleanErr&&<><small className="amber model-why" title={m.error}>{cleanErr}</small><small className="muted model-meta">{m.lastStatus?`HTTP ${m.lastStatus} · `:''}No answer {when(m.checkedAt)} · {m.okAt?`Last answered ${when(m.okAt)}`:'Still in use'}</small></>}</td><td><div className="capabilities">{m.tools&&<span>Tools</span>}{m.reasoning&&<span>Reasoning</span>}{m.context>0&&<span>{Math.round(m.context/1000)}k context</span>}</div></td><td className="numeric mono">{ms(m.latency)}</td><td className="numeric"><input key={`${m.id}:${m.priority}`} className="priority-input" aria-label={'Priority for '+m.id} type="number" min="0" max="1000" defaultValue={m.priority} onKeyDown={e=>{if(e.key==='Enter')e.currentTarget.blur();}} onBlur={async e=>{const el=e.currentTarget;if(el.value.trim()===''||!Number.isFinite(Number(el.value))){el.value=String(m.priority);return;}if(Number(el.value)!==m.priority&&!await act('priority','/admin/model',{id:m.id,priority:Number(el.value)}))el.value=String(m.priority);}}/></td><td><div className="row-actions">{pending==='probe:'+m.id?<Button onClick={checker.cancel} title="Stop this check"><Loader2 size={14} className="spin"/>Cancel</Button>:<Button disabled={!!pending||m.cooldownUntil>Date.now()} title={m.cooldownUntil>Date.now()?`On cooldown until ${time(m.cooldownUntil)}`:'Check model availability'} onClick={()=>act('probe:'+m.id,'/admin/probe',{id:m.id},'Availability checked',checker.start())}><Activity size={14}/>Check</Button>}<button className="icon-button" aria-label={'Try '+m.name} onClick={()=>select(m.id)}><Terminal size={16}/></button></div></td></tr>;})}</tbody></table></div>:<Empty title={query||state!=='all'||shown!=='all'?'No matching models':'Discover your models'}>Refresh the catalog to load the provider’s current model list. A listed model is unchecked until it answers a request.</Empty>}
    <div className="table-footnote"><AlertCircle size={14}/> Unchecked also covers a model whose latest check got a temporary refusal (rate limit, server error). The reason is shown under it, and requests still try it.</div>
    <div className="table-footnote"><AlertCircle size={14}/> Availability checks send a small inference request. Lower priority numbers run first; coding scores are heuristics, not measured benchmarks.</div></section>
    <section className="section-block form-section policy-section"><h2>When a model fails</h2><p className="subtle">How requests treat a model that errors or is refused. A used-up exit is handled on the Routing page and never pauses a model.</p><ModelPolicy data={data} act={act}/></section></>;
}

// Kilo works without an account; a saved key replaces the anonymous limit with the account's own.
function KiloKey({p,act,pending}:{p:Provider;act:Function;pending:string}){
  const [key,setKey]=useState('');
  return <div className="inline-form" style={{marginTop:12}}><input type="password" autoComplete="off" aria-label="Kilo API key" value={key} onChange={e=>setKey(e.target.value)} placeholder={p.apiKey?'Key saved. Enter a new one to replace it':'Optional Kilo API key'}/>
    <Button disabled={!key.trim()||!!pending} onClick={()=>act('provider','/admin/providers',{...p,apiKey:key.trim()},'Kilo key saved').then((ok:boolean)=>{if(ok)setKey('');})}>Save key</Button>
    {p.apiKey&&<Button disabled={!!pending} onClick={()=>act('provider','/admin/providers',{...p,apiKey:''},'Kilo key removed')}>Remove</Button>}</div>;
}
function NexaModelKey({p,act,pending,onAddAnother}:{p:Provider;act:Function;pending:string;onAddAnother:()=>void}){
  const [key,setKey]=useState('');
  const saveKey=()=>act('provider','/admin/providers',{...p,apiKey:key.trim(),enabled:true},'NexaModel API key saved').then((ok:boolean)=>{if(ok){setKey('');void act('discover','/admin/discover',{providerId:p.id},'NexaModel models refreshed');}});
  return <>
    <div className="inline-form" style={{marginTop:12}}>
      <input type="password" autoComplete="off" aria-label={`${p.name} API key`} value={key} onChange={e=>setKey(e.target.value)} onKeyDown={e=>{if(e.key==='Enter'&&key.trim()&&!pending){e.preventDefault();void saveKey();}}} placeholder={p.apiKey?'Key saved. Enter a new nxm_... key to replace it':'Paste your NexaModel API key (nxm_...)'}/>
      <Button variant={p.apiKey?'':'primary'} disabled={!key.trim()||!!pending} onClick={()=>void saveKey()}>Save key</Button>
      {p.apiKey&&<Button disabled={!!pending} onClick={()=>act('provider','/admin/providers',{...p,apiKey:'',enabled:false},'NexaModel API key removed')}>Remove</Button>}
    </div>
    <div className="provider-route nexa-actions">
      <span>Need multiple model groups? Add 2–3 keys as separate providers.</span>
      <button type="button" className="text-button" onClick={onAddAnother}><Plus size={14}/>Add another key</button>
      <a className="text-button" href={NEXAMODEL_URL} target="_blank" rel="noopener noreferrer">Get API key <ArrowUpRight size={14}/></a>
    </div>
  </>;
}
function Providers({data,act,action,pending,openWorkbuddy,openZai,openDeepai}:{data:Snapshot;act:Function;action:Function;pending:string;openWorkbuddy:()=>void;openZai:()=>void;openDeepai:()=>void}){
  const [adding,setAdding]=useState(false);const [addingPreset,setAddingPreset]=useState<ProviderPreset|undefined>(undefined);const isNexa=(p:Provider)=>p.id==='nexamodel'||/^https?:\/\/api\.nexamodel\.app\b/i.test(p.baseUrl);
  const {confirm,dialog}=useConfirm();const [routing,setRouting]=useState<Provider|null>(null);const [editing,setEditing]=useState<Provider|null>(null);
  return <>{dialog}{editing&&<ProviderEditDialog provider={editing} onClose={()=>setEditing(null)} onSave={async(changes,reload)=>{const ok=await act('provider','/admin/providers',{...editing,...changes},'Provider saved');if(ok&&reload)await act('discover','/admin/discover',{},'Model catalog refreshed');return ok;}}/>}{routing&&<ProviderRoutesDialog provider={routing} data={data} onClose={()=>setRouting(null)} onSave={routes=>act('provider','/admin/providers',{...routing,routes},'Routes saved')}/>}<div className="section-toolbar plain"><span className="subtle">{data.settings.providers.filter(p=>p.enabled).length} enabled providers</span><span className="toolbar-spacer"/><Button variant="primary" onClick={()=>{setAddingPreset(undefined);setAdding(true);}}><Plus size={15}/>Add provider</Button></div>
    <div className="provider-list">{data.settings.providers.map(p=><section key={p.id} className="provider-row"><div className={'provider-symbol '+(p.kind==='free'||p.kind==='kilo'||p.kind==='workbuddy'||p.kind==='zai'||p.kind==='deepai'||isNexa(p)?'accent':'')}>{isNexa(p)?<NexaLogo size={24} tone="page"/>:p.kind==='workbuddy'?<Sparkles size={22}/>:<Server size={23}/>}</div><div className="provider-description"><h2>{p.name} {(p.kind==='free'||p.kind==='kilo'||p.kind==='workbuddy'||p.kind==='zai'||p.kind==='deepai')&&<span className="inline-label">Built in</span>}{p.id==='nexamodel'&&<span className="inline-label">OpenAI &amp; Anthropic</span>}</h2><p>{p.kind==='free'?'Source-derived identity, tool schemas, sessions, and Free model discovery.':p.kind==='kilo'?'Free chat models from Kilo Gateway. No account needed; Kilo limits anonymous use per network address.':p.kind==='workbuddy'?'Pooled WorkBuddy AI models (DeepSeek V4.1, GLM-5.2, Kimi-K2.7, MiniMax-M3) with OAuth sign-in and automatic token refresh.':p.kind==='zai'?'GLM-5.4 and GLM-5.3-Flash from your Z.ai coding-plan accounts. Pooled auto-rotation is on by default (or switch to single active account).':p.kind==='deepai'?'Pooled DeepAI Code models (Chat & Responses) with PKCE OAuth, Theos quota rotation, context compaction, and speech/search extensions.':p.id==='nexamodel'?'Unified API gateway for Claude, GPT, Gemini, Grok & DeepSeek (OpenAI & Anthropic compatible). Enter your nxm_ API key below, or add extra keys for other NexaModel groups.':p.baseUrl}</p><div className="provider-meta"><span>{p.kind==='free'?'OpenCode Free':p.kind==='kilo'?'Kilo free models':p.kind==='workbuddy'?'WorkBuddy AI pool':p.kind==='zai'?'Z.ai coding plan':p.kind==='deepai'?'DeepAI Code pool':p.kind==='opencode'?'OpenCode server (v1 REST)':isNexa(p)?'OpenAI & Anthropic compatible':'OpenAI compatible'}</span><span>{data.models.filter(m=>m.providerId===p.id).length} models</span></div>{p.kind==='zai'?<ZaiRoutePick p={p} data={data} act={act}/>:<div className="provider-route"><span>Route: <b>{providerRouteText(p,data)}</b></span><button type="button" className="text-button" onClick={()=>setRouting(p)}>Change</button></div>}{p.kind==='kilo'&&<KiloKey p={p} act={act} pending={pending}/>}{p.id==='nexamodel'&&<NexaModelKey p={p} act={act} pending={pending} onAddAnother={()=>{setAddingPreset(nextNexaModelPreset(data.settings.providers));setAdding(true);}}/>}{p.kind==='workbuddy'&&<div className="provider-route"><span>Accounts, OAuth sign-in, and pool settings live in the WorkBuddy AI tab.</span><button type="button" className="text-button" onClick={openWorkbuddy}>Open <ArrowRight size={14}/></button></div>}{p.kind==='zai'&&<div className="provider-route"><span>Accounts, signups, inbox, and claims live in the Z.ai area.</span><button type="button" className="text-button" onClick={openZai}>Open <ArrowRight size={14}/></button></div>}{p.kind==='deepai'&&<div className="provider-route"><span>Accounts, PKCE sign-in, Theos quotas, and inference settings live in the DeepAI area.</span><button type="button" className="text-button" onClick={openDeepai}>Open <ArrowRight size={14}/></button></div>}</div><div className="provider-controls"><Toggle checked={p.enabled} onChange={enabled=>act('provider','/admin/providers',{...p,enabled},enabled?'Provider enabled':'Provider disabled').then((ok:boolean)=>{if(ok&&enabled&&(p.kind==='workbuddy'||p.kind==='zai'||p.kind==='deepai'||(isNexa(p)&&p.apiKey)))void act('discover','/admin/discover',{providerId:p.id},'Model catalog refreshed');})} label={p.enabled?'Enabled':'Disabled'} name={p.name}/><div className="provider-actions">{(p.kind==='openai'||p.kind==='opencode')&&<button className="icon-button" aria-label={'Edit '+p.name} title="Edit" onClick={()=>setEditing(p)}><Pencil size={16}/></button>}{p.id!=='opencode'&&p.id!=='kilo'&&p.id!=='workbuddy'&&p.id!=='zai'&&p.id!=='deepai'&&p.id!=='nexamodel'&&<button className="icon-button danger" aria-label={'Delete '+p.name} onClick={async()=>{if(await confirm(<>Delete provider <strong>{p.name}</strong>? Its {data.models.filter(m=>m.providerId===p.id).length} models leave the catalog, and any chain that uses them skips them. Your client keys are not affected.</>,{title:'Delete provider',confirm:'Delete provider'}))act('delete','/admin/providers/delete',{id:p.id},'Provider removed');}}><Trash2 size={16}/></button>}</div></div></section>)}
    </div>
    {adding&&<ProviderAddDialog data={data} preset={addingPreset} onClose={()=>{setAdding(false);setAddingPreset(undefined);}} onSave={async body=>{const ok=await act('provider','/admin/providers',body,'Provider added');if(ok)void act('discover','/admin/discover',{},'Model catalog refreshed');return ok;}}/>}
    <div className="note"><Shield size={17}/><p>Compatible provider keys are stored in the local encrypted settings vault. The built-in Free provider sends public credentials; your client API key is never forwarded upstream. The optional real-server adapter sends text conversation snapshots and does not run native client tools.</p></div></>;
}

function Proxies({action,notice,refresh,go,data}:{action:Function;notice:Notice;refresh:()=>void;go:(p:Page)=>void;data:Snapshot}){
  return <PoolPanel notice={notice} action={action} refresh={refresh} go={go} backup={data.backup}/>;
}

// The sub-page under Routing where a route is set up, if it has one.
const settingsPage=(r:NetworkRoute):Page|undefined=>r.id==='proxy-pool'?'Proxies':r.id==='psiphon'?'Psiphon':r.id==='surfshark'?'Surfshark':r.kind==='warp'?'WARP':r.kind==='relay'?'Relays':undefined;
function Routes({data,act,action,pending,relayOnly,notice,refresh,go}:{data:Snapshot;act:Function;action:Function;pending:string;relayOnly:boolean;notice:Notice;refresh:()=>void;go:(p:Page)=>void}){
  const {confirm,dialog}=useConfirm();const [adding,setAdding]=useState(false);const [form,setForm]=useState({name:'',kind:relayOnly?'relay':'proxy',url:'',token:'',buffered:false,models:''});const [testing,setTesting]=useState<NetworkRoute|null>(null);const [managing,setManaging]=useState<{route:NetworkRoute;mode:'update'|'remove'}|null>(null);
  useEffect(()=>{setForm({name:'',kind:relayOnly?'relay':'proxy',url:'',token:'',buffered:false,models:''});setAdding(false);},[relayOnly]);
  const rows=data.settings.routes.filter(r=>relayOnly?r.kind==='relay':true);
  // The map is a second view of the same settings; the choice of view is remembered on this device.
  const [view,setView]=useState<'list'|'map'>(()=>{try{return localStorage.getItem('polygate-routing-view')==='map'?'map':'list';}catch{return 'list';}});
  const pickView=(v:'list'|'map')=>{setView(v);try{localStorage.setItem('polygate-routing-view',v);}catch{/* storage can be disabled */}};
  const removeRoute=async(r:NetworkRoute)=>{if(platformOf(r)){setManaging({route:r,mode:'remove'});return;}if(await confirm(<>Delete {relayOnly?'relay':'route'} <strong>{r.name}</strong>? Requests can no longer use it.</>,{title:relayOnly?'Delete relay':'Delete route',confirm:relayOnly?'Delete relay':'Delete route'}))act('delete','/admin/routes/delete',{id:r.id},'Route removed');};
  const addForm=adding&&<section className="section-block form-section"><h2>Add {relayOnly?'an edge relay':'a network route'}</h2><form onSubmit={e=>{e.preventDefault();action('route','/admin/routes',{...form,models:form.models.split(',').map(x=>x.trim()).filter(Boolean)},'Route added').then(()=>setAdding(false)).catch(()=>{});}}><div className="form-grid"><Field label="Name"><input required value={form.name} onChange={e=>setForm({...form,name:e.target.value})} placeholder={relayOnly?'My Cloudflare relay':'My network route'}/></Field><Field label="Connection type"><Select value={form.kind} onChange={v=>setForm({...form,kind:v})}>{!relayOnly&&<><option value="proxy">HTTP / SOCKS proxy</option><option value="warp">WARP local proxy</option></>}<option value="relay">Header-contract relay</option></Select></Field><Field label="Endpoint URL" hint={form.kind==='relay'?'Use the full function URL, including /.netlify/functions/relay when applicable.':form.kind==='warp'?'Leave empty for the configured WARP SOCKS port.':'HTTP, HTTPS, SOCKS4, or SOCKS5. Authenticated IPv4 proxy URLs are supported.'}><input type="url" required={form.kind!=='warp'} value={form.url} onChange={e=>setForm({...form,url:e.target.value})} placeholder={form.kind==='relay'?'https://your-relay.workers.dev':form.kind==='warp'?'socks5://127.0.0.1:40000':'http://user:password@127.0.0.1:8080'}/></Field>{form.kind==='relay'&&<Field label="Relay access token (optional)" hint="Sent as x-relay-key. The relay must validate it."><input type="password" autoComplete="off" value={form.token} onChange={e=>setForm({...form,token:e.target.value})}/></Field>}</div>{form.kind==='relay'&&<><Field label="Model allowlist (optional)" hint="Comma-separated IDs used by the rotation selector. Leave empty for all models."><input value={form.models} onChange={e=>setForm({...form,models:e.target.value})}/></Field><Toggle checked={form.buffered} onChange={v=>setForm({...form,buffered:v})} label="This relay buffers responses" detail="Enable for Lambda-style Netlify functions; SSE remains valid but deltas arrive after completion."/></>}<div className="form-actions"><Button onClick={()=>setAdding(false)}>Cancel</Button><Button type="submit" variant="primary" disabled={!!pending}>Save route</Button></div></form></section>;
  const switcher=!relayOnly&&<div className="seg view-switch" role="tablist" aria-label="Routing view" onKeyDown={tabKeys}>{(['list','map'] as const).map(v=><button key={v} role="tab" aria-selected={view===v} tabIndex={view===v?0:-1} className={view===v?'on':''} onClick={()=>pickView(v)}>{v==='list'?<ListOrdered size={15}/>:<Workflow size={15}/>}{v==='list'?'List':'Map'}</button>)}</div>;
  const showDialogs=<>{dialog}{testing&&<RouteTestDialog route={testing} providers={data.settings.providers} onClose={()=>setTesting(null)} onDone={refresh}/>}{managing&&(managing.mode==='update'?<RelayUpdateDialog route={managing.route} settings={data.settings} onClose={()=>setManaging(null)} onDone={refresh} notice={notice}/>:<RelayRemoveDialog route={managing.route} settings={data.settings} onClose={()=>setManaging(null)} onDone={refresh} notice={notice}/>)}</>;
  if(!relayOnly&&view==='map')return <>{showDialogs}{switcher}{addForm}<RoutingMap data={data} act={act} pending={pending} notice={notice} go={go} onTest={setTesting} onManage={(route,mode)=>setManaging({route,mode})} onDelete={removeRoute} onAddRoute={()=>setAdding(true)} onShowList={()=>pickView('list')}/></>;
  return <>{showDialogs}{switcher}{relayOnly&&<RelayDeployBar onDeployed={refresh} onNotice={notice} saved={{vercel:!!data.settings.deployTokens?.vercel,netlify:!!data.settings.deployTokens?.netlify,cloudflare:!!data.settings.deployTokens?.cloudflare,deno:!!data.settings.deployTokens?.deno}} savedAccount={!!data.settings.deployAccounts?.cloudflare} savedDenoOrg={!!data.settings.deployAccounts?.deno} existing={data.settings.routes.filter(r=>r.kind==='relay').map(r=>/^Vercel relay ([a-z]{3}\d) /.exec(r.name)?.[1]||'').filter(Boolean)}/>}{relayOnly&&<RelayResults routes={data.settings.routes} onRemove={r=>setManaging({route:r,mode:'remove'})}/>}<div className="section-toolbar plain"><span className="subtle">{relayOnly?'Vercel · Netlify · Cloudflare · Deno · custom':'Every exit in one list. Proxies, Relays, WARP, Psiphon and Surfshark are set up on their own pages under Routing.'}</span><span className="toolbar-spacer"/><Button variant="primary" onClick={()=>setAdding(!adding)}><Plus size={15}/>Add {relayOnly?'relay':'route'}</Button></div>
    <section className="route-tickets">{rows.length?rows.map((r,i)=>{const chosen=data.settings.routeId===r.id;const out=usedUp(r);return <div key={r.id} className={`route-ticket ${chosen?'chosen':''} ${out?'used':''} ${!r.enabled?'off':''}`} style={{'--stock':chosen?'var(--stock-1)':`var(--stock-${i%2+2})`} as CSSProperties}><div className="route-main"><div className="route-head"><strong className="route-name">{r.name}</strong><span className="protocol">{r.kind}</span>{r.buffered&&<small className="amber" title="Buffered: nothing arrives until the whole answer is ready, and the host may stop a long one. Fine for light, short requests; not recommended for long OpenCode sessions. Vercel is the best choice for OpenCode.">Buffered · light use</small>}</div><small className="route-where mono">{r.kind==='direct'?'Your current network connection':r.url||'Local WARP proxy'}</small>{!relayOnly&&usedByText(r,data)&&<small className="route-uses">{usedByText(r,data)}</small>}<div className="route-health">{!relayOnly&&data.routeInfo?.[r.id]?.role==='backup'&&<Badge state="neutral">Backup</Badge>}{(()=>{const info=data.routeInfo?.[r.id];if(info)return <><Badge state={info.tone}>{info.label}</Badge>{info.detail&&<small className="muted">{info.detail}</small>}</>;return <Badge state={!r.enabled?'neutral':r.status==='healthy'?'healthy':r.status?.startsWith('HTTP')?'cooldown':r.status?'error':'neutral'}>{!r.enabled?'Disabled':r.status||'Not tested'}</Badge>;})()}{r.latency?<small className="mono">{ms(r.latency)}</small>:null}{(r.cooldownUntil||0)>Date.now()&&<small className="amber">Paused until {time(r.cooldownUntil!)} after failed connections</small>}</div></div><div className="row-actions">{data.settings.routeId===r.id?<><span className="in-use"><Check size={14}/>In use</span>{r.id==='proxy-pool'&&<Button disabled={!!pending} title="Go back to your previous route; the pool is then used only when that route's exit is used up" onClick={()=>act('role','/admin/pool/role',{select:false},'Pool is now standby only')}>Make standby only</Button>}</>:<Button disabled={!!pending} onClick={()=>act('route','/admin/settings',{routeId:r.id},'Gateway route updated')}>Use this exit</Button>}{(r.cooldownUntil||0)>Date.now()&&<Button disabled={!!pending} title={'Paused after failed connections until '+time(r.cooldownUntil!)+'. Try it again now.'} onClick={()=>act('resume:'+r.id,'/admin/routes/resume',{id:r.id},'Route resumed')}><Play size={14}/>Resume now</Button>}<Button disabled={!!pending} onClick={()=>setTesting(r)}><FlaskConical size={14}/>Test</Button>{!relayOnly&&settingsPage(r)&&<Button title={'Open the '+settingsPage(r)+' page'} onClick={()=>go(settingsPage(r)!)}><Cog size={14}/>Settings</Button>}{platformOf(r)&&<Button disabled={!!pending} title="Deploy the current relay code to this relay again; its address and access token stay the same" onClick={()=>setManaging({route:r,mode:'update'})}>Update</Button>}<Button disabled={!!pending} title={r.id==='direct'?(r.enabled?'Never send requests from your own network address. Needs another route to be on.':'Allow requests to use your own network address again'):undefined} onClick={()=>act('toggle:'+r.id,'/admin/routes/toggle',{id:r.id,enabled:!r.enabled},r.enabled?(r.id==='direct'?'Direct is off: requests will not use your own address':'Route disabled'):'Route enabled')}>{r.enabled?'Disable':'Enable'}</Button>{r.id!=='direct'&&r.id!=='warp'&&r.id!=='psiphon'&&r.id!=='surfshark'&&<button className="icon-button danger" aria-label={'Delete route '+r.name} onClick={()=>removeRoute(r)}><Trash2 size={15}/></button>}</div>{out&&<Stamp until={r.exhaustedUntil!} refused={r.status?.startsWith('Refused')}/>}</div>;}):<div className="section-block"><Empty icon={Radio} title="Connect your first relay">Add the endpoint of a deployed relay. Polygate preserves the target URL, path, body, status, and streaming response.</Empty></div>}</section>
    {!relayOnly&&<section className="section-block form-section policy-section"><h2>Routing policy</h2><p className="subtle">How requests choose an exit, and what happens when one is used up or cannot connect. The map view shows the same settings.</p><ExitPolicy data={data} act={act} go={go}/></section>}
    {addForm}
    <div className="note"><Shield size={17}/><p>{relayOnly?'Relay endpoints see your request content and upstream credentials. Use endpoints you control. Polygate deploys the bundled templates for you with a platform token that it uses for the deploy and keeps only if you ask it to remember it; each relay gets its own generated access token. A relay is the TLS client OpenCode Free sees, and OpenCode Free accepts only Bun’s TLS cipher list: Bun (Vercel), or Node with that list (Vercel Node, Netlify).':'Requests use the selected route. A disabled or unavailable route returns an error; Polygate does not silently send traffic directly. SOCKS traffic is bridged through Polygate’s built-in SOCKS bridge.'}</p></div>
    {relayOnly&&<section className="section-block form-section"><h2>Relay wire contract</h2><pre className="code-block">{`POST https://your-relay/\nx-relay-target: https://opencode.ai\nx-relay-path: /inference/v1/chat/completions\nx-relay-key: <optional access token>\n\nOriginal inference headers and JSON body`}</pre><p className="muted">The Vercel template (streaming, Bun or Node) and the buffered Netlify template (Node) carry OpenCode Free and other providers. Cloudflare Workers and Deno Deploy cannot set the TLS cipher list OpenCode Free checks, so they are offered for Z.ai, Kilo, and custom providers and skipped for OpenCode Free automatically. Test any deployed relay from this app: the Test button sends a real chat request.</p></section>}
  </>;
}

function RequestPage({data,act}:{data:Snapshot;act:Function}){const {confirm,dialog}=useConfirm();const [selected,setSelected]=useState('');const [query,setQuery]=useState('');const [filter,setFilter]=useState('all');const rows=data.logs.filter(l=>(l.model+' '+l.route+' '+l.protocol+' '+l.error).toLowerCase().includes(query.toLowerCase())&&(filter==='all'||(filter==='errors'?l.status>=400:l.status<400)));return <>{dialog}<section className="section-block"><div className="section-toolbar"><div className="search"><Search size={16}/><input aria-label="Search activity" placeholder="Filter model, protocol, route, error…" value={query} onChange={e=>setQuery(e.target.value)}/></div><Select aria-label="Request result" value={filter} onChange={v=>setFilter(v)}><option value="all">All requests</option><option value="success">Successful</option><option value="errors">Failed</option></Select><span className="toolbar-spacer"/><Button onClick={async()=>{if(await confirm('Clear all recorded activity? The request list and its details are removed.',{title:'Clear activity',confirm:'Clear activity'}))act('logs','/admin/logs/clear',{},'Activity cleared');}}><Trash2 size={14}/>Clear activity</Button></div><Logs rows={rows} selected={selected} onSelect={r=>setSelected(selected===r.id?'':r.id)}/><p className="subtle table-hint">Select a row to see the request shape recorded with it: sizes, counts, header names and the upstream answer. Prompts, completions and credentials are never recorded.</p></section>{selected&&<RequestDetail id={selected} onClose={()=>setSelected('')}/>}{rows.filter(l=>l.error).length>0&&<section className="section-block form-section"><h2>Recent errors</h2>{rows.filter(l=>l.error).slice(0,8).map(l=><div className="error-row" key={l.id}><Badge state={statusState(l.status)}>{l.status}</Badge><div><strong>{l.model}</strong><p>{l.error}</p></div><span className="mono subtle">{time(l.time)}</span></div>)}</section>}</>;}

function Preferences({data,act,copy,pending,notice,refresh,onSignedOut}:{data:Snapshot;act:Function;copy:(s:string)=>void;pending:string;notice:Notice;refresh:()=>void;onSignedOut:()=>void}){
  const [form,setForm]=useState({maxConcurrent:String(data.settings.maxConcurrent),maxQueue:String(data.settings.maxQueue),timeoutSec:String(data.settings.timeoutMs/1000),retries:String(data.settings.retries),refreshMinutes:String(data.settings.refreshMinutes),queueWaitSec:String((data.settings.queueWaitMs||0)/1000)});
  // Unsaved edits are shown next to the Save button, so it is clear whether what is on screen is what is applied.
  const dirty=form.maxConcurrent!==String(data.settings.maxConcurrent)||form.maxQueue!==String(data.settings.maxQueue)||form.timeoutSec!==String(data.settings.timeoutMs/1000)||form.retries!==String(data.settings.retries)||form.refreshMinutes!==String(data.settings.refreshMinutes)||form.queueWaitSec!==String((data.settings.queueWaitMs||0)/1000);
  return <><div data-set="Limits"><section className="section-block form-section"><h2>Gateway limits <ApplyTag when="save"/></h2><p className="muted">Queue waiting, retries, and inference share the same request deadline.</p><form onSubmit={e=>{e.preventDefault();const n=(v:string,f:number)=>{const t=v.trim();if(!t)return f;const x=Number(t);return Number.isFinite(x)?x:f;};const next={maxConcurrent:Math.trunc(n(form.maxConcurrent,data.settings.maxConcurrent)),maxQueue:Math.trunc(n(form.maxQueue,data.settings.maxQueue)),timeoutMs:Math.round(n(form.timeoutSec,data.settings.timeoutMs/1000)*1000),retries:Math.trunc(n(form.retries,data.settings.retries)),refreshMinutes:Math.trunc(n(form.refreshMinutes,data.settings.refreshMinutes)),queueWaitMs:Math.round(n(form.queueWaitSec,(data.settings.queueWaitMs||0)/1000)*1000)};void act('settings','/admin/settings',next,'Gateway settings saved').then((ok:boolean)=>{if(ok)setForm({maxConcurrent:String(next.maxConcurrent),maxQueue:String(next.maxQueue),timeoutSec:String(next.timeoutMs/1000),retries:String(next.retries),refreshMinutes:String(next.refreshMinutes),queueWaitSec:String(next.queueWaitMs/1000)});});}}><div className="form-grid three"><Field label="Concurrent requests" hint="0 = no limit"><input type="number" required min="0" max="64" value={form.maxConcurrent} onChange={e=>setForm({...form,maxConcurrent:e.target.value})}/></Field><Field label="Queue capacity"><input type="number" required min="0" max="512" value={form.maxQueue} onChange={e=>setForm({...form,maxQueue:e.target.value})}/></Field><Field label="Deadline (seconds)"><input type="number" required min="1" max="600" value={form.timeoutSec} onChange={e=>setForm({...form,timeoutSec:e.target.value})}/></Field><Field label="Transient retries"><input type="number" required min="0" max="2" value={form.retries} onChange={e=>setForm({...form,retries:e.target.value})}/></Field><Field label="Catalog refresh (minutes)"><input type="number" required min="5" max="1440" value={form.refreshMinutes} onChange={e=>setForm({...form,refreshMinutes:e.target.value})}/></Field><Field label="Queue wait (seconds)" hint="0 waits until the deadline. A shorter wait answers 429 so clients can retry."><input type="number" required min="0" max="120" value={form.queueWaitSec} onChange={e=>setForm({...form,queueWaitSec:e.target.value})}/></Field></div><div className="form-actions">{dirty&&<span className="apply-tag dirty" role="status">Unsaved changes</span>}<Button type="submit" variant="primary" disabled={!!pending}>Save settings</Button></div></form></section></div><div data-set="Client keys"><KeysPanel data={data} copy={copy} notice={notice} refresh={refresh}/></div><div data-set="Identity"><section className="section-block form-section"><h2>Adaptive provider <ApplyTag when="now"/></h2><div className="inline-form"><p className="muted">Refresh the OpenCode source-derived identity recipe. Requests use the last valid cached recipe when sources are unreachable.</p><Button disabled={!!pending} onClick={()=>act('identity','/admin/identity/refresh',{},'Identity refresh completed')}><RefreshCw size={15} className={pending==='identity'?'spin':''}/>Refresh identity</Button></div></section></div><div data-set="Security"><SecurityPanel serverMode={data.server?.mode==='server'} notice={notice} onSignedOut={onSignedOut}/></div><div data-set="HTTPS"><HttpsPanel serverMode={data.server?.mode==='server'} notice={notice}/></div><div data-set="Alerts"><NotifySettings data={data} notice={notice} refresh={refresh}/></div></>;
}
