import {ClientConnect} from './client-connect';
import {PoolNavigation,poolNames} from './pool-navigation';
import {CommandMenu,ShortcutHelp,Setup,SettingsSearch,sections,recall,remember} from './workspace';
import {Star,Stethoscope} from 'lucide-react';
import {AppearancePanel} from './appearance-panel';
import {useState,useEffect,useCallback,useRef,type ReactNode,type CSSProperties} from 'react';
import {RelayDeployBar} from './relay-deploy';
import {RelayUpdateDialog,RelayRemoveDialog,RelayResults,platformOf} from './relay-manage';
import {RouteTestDialog} from './route-test';
import {useUpdates,UpdateBanner,UpdatesPanel} from './updates';
import {DesktopPanel,useDesktopView} from './desktop';
import {MiniView} from './mini';
import type {ZaiMiniAvail,DeepaiMiniAvail,FreebuffMiniAvail,MiniTargetPage} from './mini-logic';
import {LogsPage} from './logs';
import {UsagePage} from './usage';
import {BackupPanel} from './backup';
import {McpPage} from './mcp';
import {ChainsPage} from './chains';
import {Playground} from './playground';
import {AgentApp} from './agent';
import {ZaiArea} from './providers/zai/area';
import {BriefcaseBusiness,CloudCog,FolderCode} from 'lucide-react';
import {WorkbuddyArea} from './providers/workbuddy/area';
import {DeepaiArea} from './providers/deepai/area';
import {FreebuffArea} from './providers/freebuff/area';
import {DoctorPage} from './doctor';
import {Activity,ArrowRight,ArrowUpRight,Bot,Check,CheckCircle2,ChevronRight,Clipboard,Code2,Copy,Cpu,Loader2,Pause,Play,Plus,RefreshCw,Search,Server,Shield,Terminal,Trash2,Workflow,X,AlertCircle,KeyRound,Radio,Route, FlaskConical,ListOrdered,Minimize2} from 'lucide-react';
import {api,at,BASE,hasToken,dropToken,isCancelled} from './api';
import {RecoveryChecklist} from './recovery';
import {Login,NotificationsMenu,WarpPanel,PoolPanel,KeysPanel,SecurityPanel,NotifySettings,HttpsPanel,MetricsPanel,RequestDetail,type Notice} from './panels';
import {PsiphonPanel} from './psiphon';
import {SurfsharkPanel} from './surfshark';
import {TorPanel,LanternPanel,UrnetworkPanel,VpnClientPanel} from './extra-vpns';
import {Guide} from './guide';
import type {Model,Settings,LogRow,Provider,Route as NetworkRoute} from '../backend/types';

import {Sidebar,inRouting} from './sidebar';
export type Page='Overview'|'Models'|'Chains'|'Providers'|'Z.ai'|'DeepAI'|'Freebuff'|'WorkBuddy'|'QwenWork'|'Proxies'|'Relays'|'WARP'|'Psiphon'|'Surfshark'|'Tor'|'Lantern'|'URnetwork'|'Mullvad'|'Windscribe'|'Routing'|'Doctor'|'MCP'|'Playground'|'Agent'|'Requests'|'Usage'|'Logs'|'Settings'|'Guide';
const descriptions:Record<Page,string>={Overview:'Your models. One local endpoint.',Models:'Discover, check, and prioritize the models your clients can use.',Chains:'Name a list of models. Clients ask for it and Polygate tries them in your order.',Providers:'Choose where model requests run, enable built-in pools, and connect external endpoints.',
  'Z.ai':'Your pooled Z.ai accounts, signups, verification inbox, and claims.',
  QwenWork:'Manage accounts, quota and models.',
  WorkBuddy:'Sign in, choose models and manage your accounts.',
  DeepAI:'Your pooled DeepAI Code accounts, PKCE sign-in, Theos quotas, and inference settings.',
  Freebuff:'Manage Freebuff credentials, model catalog, experimental Workspace Agent, and standalone Device Worker.',
  Doctor:'Inspect Python genenv, Playwright Chromium, and sync Kilo reasoning metadata.',
  Proxies:'Find a working route. Keep the good ones.',Relays:'Connect an edge relay using the shared forwarding contract.',WARP:'Cloudflare WARP as a local exit: connect it, choose its engine and port.',Psiphon:'Psiphon regions as one exit: pick regions, connect, and choose how they take turns.',Surfshark:'Your Surfshark account as one exit: save your WireGuard key pair, pick locations, and choose how they take turns.',Tor:'Local Tor daemon with cookie-authenticated control port rotation and excluded exit tracking.',Lantern:'Official Lantern desktop proxy or headless lantern-radiance with server-tag rotation.',URnetwork:'Zero-binary residential HTTP proxy provisioned automatically via api.bringyour.com.',Mullvad:'Control your installed Mullvad VPN CLI system-wide with ownership-safe disconnect.',Windscribe:'Control your installed Windscribe CLI system-wide with ownership-safe disconnect.',Routing:'Choose the exit requests use, and what happens when one is used up or fails.',Playground:'Make a real request through your gateway.',Agent:'A coding agent that works in a folder you choose, through your models. It asks before it changes things, as its mode says.',Requests:'Request outcomes and timing. Prompts stay out of the log.',Usage:'How much you used, day by day, for as long as a year.',Logs:'Everything the gateway did, searchable and filterable.',MCP:'One MCP address for all your tool servers, through your own routes.',Settings:'Local credentials, limits, and application preferences.',Guide:'Everything Polygate does, in plain words. Search it, and open the page where each part lives.'};
import {useConfirm} from './confirm';
import {ProviderRoutesDialog,ZaiRoutePick,providerRouteText,usedByText} from './provider-routes';
import {ProviderAddDialog,ProviderEditDialog,NEXAMODEL_URL,nextNexaModelPreset,type ProviderPreset} from './provider-edit';
import {KeyDialog} from './key-dialog';
import {Pencil,Settings as Cog} from 'lucide-react';
import {NexaLogo,ms,time,when,statusState,tickWhileVisible,usePoll,useCancel,tabKeys,Button,Badge,Empty,Field,Toggle,Select,Logs,gatewayState,ApplyTag,SectionNav,type Snapshot} from './ui';
import {Stamp,usedUp} from './daypass';
import {DayTicket,ProviderHealth,Failures,ExitsSummary,ClientsSummary,GatewayFacts,type OverviewMetrics} from './overview-parts';
import {ProviderChecks} from './model-checks';
import {ExitPolicy,ModelPolicy} from './routing-policy';
import {RoutingMap} from './routing-map';

export function App(){
  const [page,setPage]=useState<Page>(()=>{
    const saved=recall('last-page');
    return Object.hasOwn(descriptions,saved)&&(saved!=='Agent'||!!window.polygateDesktop)?saved as Page:'Overview';
  });const [data,setData]=useState<Snapshot|null>(null);const [error,setError]=useState('');const [toast,setToast]=useState<{message:string;kind:'ok'|'error';seq:number}|null>(null);const [pending,setPending]=useState('');const [selectedModel,setSelectedModel]=useState(()=>recall('last-model')||'auto');
  useEffect(()=>remember('last-model',selectedModel),[selectedModel]);
  const [connect,setConnect]=useState('');
  const [failuresOnly,showFailures]=useState(false);
  useEffect(()=>{if(page!=='Requests')showFailures(false);},[page]);const [auth,setAuth]=useState<'checking'|'login'|'ok'>('checking');
  const desktop=useDesktopView();
  const [shortcuts,setShortcuts]=useState(false);
  const [menu,setMenu]=useState(false);
  const [destination,setDestination]=useState('');
  const [finished,setFinished]=useState(()=>recall('setup')==='done');
  useEffect(()=>{
    if(!data||finished)return;
    const success=data.logs.some(l=>l.status>=200&&l.status<300);
    if(!recall('setup')&&success){
      remember('setup','done');setFinished(true);
    }else if(!recall('setup'))remember('setup','started');
  },[data,finished]);
  const setup=!!data&&!finished;
  useEffect(()=>{
    if(!data||desktop.compact)return;
    const shortcut=(e:KeyboardEvent)=>{
      if(!(e.ctrlKey||e.metaKey)||e.altKey||document.querySelector('[role="dialog"]'))return;
      if(!e.shiftKey&&/^[1-5]$/.test(e.key)&&data.server.mode==='desktop'){e.preventDefault();setPage(poolNames[Number(e.key)-1]);return;}
      if(e.key==='/'||e.code==='Slash'){e.preventDefault();setShortcuts(true);return;}
      if(e.key.toLowerCase()==='k'){
        e.preventDefault();setMenu(true);
      }
    };
    window.addEventListener('keydown',shortcut);
    return ()=>window.removeEventListener('keydown',shortcut);
  },[!!data,desktop.compact]);
  const updates=useUpdates(auth==='ok');

  const [settingsVersion,setSettingsVersion]=useState(0);const latest=useRef(0);const toasts=useRef(0);const lastPage=useRef<Page>('Overview');const zaiFrom=useRef<Page>('Overview');const deepaiFrom=useRef<Page>('Overview');const freebuffFrom=useRef<Page>('Overview');const providerFrom=useRef<Page>('Overview');
  // Ready-account count beside the Z.ai button, so the header shows pool health at a glance.
  const {data:zaiAvail,reload:reloadZaiAvail}=usePoll<ZaiMiniAvail>('/admin/zai/availability',8000,!!data);
  const zaiReady=zaiAvail?.ready??0;
  const {data:deepaiAvail,reload:reloadDeepaiAvail}=usePoll<DeepaiMiniAvail>('/admin/deepai/availability',8000,!!data);
  const deepaiReady=deepaiAvail?.ready??0;
  const {data:freebuffAvail,reload:reloadFreebuffAvail}=usePoll<FreebuffMiniAvail>('/admin/freebuff/availability',8000,!!data);
  const freebuffReady=freebuffAvail?.ready??0;
  useEffect(()=>{if(page!=='Agent')lastPage.current=page;
    if(!['WorkBuddy','QwenWork','Agent','DeepAI','Z.ai','Freebuff'].includes(page))providerFrom.current=page;
    remember('last-page',page);
    if(page!=='Settings')setDestination('');
    window.scrollTo(0,0);
    document.querySelector<HTMLElement>('.page-header h1')?.focus({preventScroll:true});
    },[page]);
  const setNotice:Notice=useCallback((message,kind='ok')=>setToast(message?{message,kind,seq:++toasts.current}:null),[]);
  const [offline,setOffline]=useState(()=>!navigator.onLine);
  const refresh=useCallback(async()=>{
    const id=++latest.current;
    const timeout=AbortSignal.timeout(12000);
    try{
      const next=await api('/admin/state',undefined,timeout);
      if(id===latest.current){setData(next);setError('');}
    }catch(e:any){
      if(id!==latest.current)return;
      if(e.status===401){setError('');setAuth('login');}
      else setError(timeout.aborted?'Gateway timed out.':e.message||'Gateway unreachable.');
    }
  },[]);
  // Keep the dashboard mounted while disconnected. Local gateways can still
  // work offline. Only refresh read-only state, never replay a user request.
  useEffect(()=>{
    const lost=()=>setOffline(true);
    const restored=()=>{setOffline(false);if(auth==='ok')void refresh();};
    window.addEventListener('offline',lost);
    window.addEventListener('online',restored);
    return ()=>{window.removeEventListener('offline',lost);window.removeEventListener('online',restored);};
  },[auth,refresh]);
  // The desktop app signs in with its token; the web dashboard with the password (session cookie).
  useEffect(()=>{(async()=>{try{if(hasToken()){await api('/admin/session',{},AbortSignal.timeout(12000));dropToken();setAuth('ok');}else{const who=await api('/admin/whoami',undefined,AbortSignal.timeout(12000));setAuth(who.authenticated?'ok':'login');}}catch(e:any){if(e.status===401)setAuth('login');else{setAuth('ok');setError(e.message);}}})();},[]);
  useEffect(()=>{if(auth!=='ok')return;return tickWhileVisible(refresh,desktop.compact?2500:4000);},[refresh,auth,desktop.compact]);
  useEffect(()=>{if(!toast)return;const t=setTimeout(()=>setToast(null),toast.kind==='error'?10000:4500);return()=>clearTimeout(t);},[toast]);
  // signal: a cancellable action (its Cancel button aborts it); a cancel is reported as such, never as an error.
  async function action(name:string,path:string,body:unknown={},success='Saved',signal?:AbortSignal){setPending(name);try{const result=await api(path,body,signal);if(success)setNotice((result as any)?.summary||success);await refresh();return result;}catch(e:any){if(e.status===401){setAuth('login');throw e;}setNotice(isCancelled(e)?'Cancelled':e.message,isCancelled(e)?'ok':'error');void refresh().catch(()=>{});throw e;}finally{setPending('');}}
  const act=(name:string,path:string,body:unknown={},success='Saved',signal?:AbortSignal)=>action(name,path,body,success,signal).then(()=>true,()=>false);
  const copy=async(value:string)=>{try{await navigator.clipboard.writeText(value);setNotice('Copied to clipboard');}catch{setNotice('Clipboard unavailable. Select and copy the value.','error');}};
  const base=location.origin+BASE+'/v1';
  async function signOut(){try{await api('/admin/logout',{});++latest.current;dropToken();try{sessionStorage.removeItem('pg-playground-draft');}catch{}setData(null);setAuth('login');}catch(e:any){setNotice(e.message||'Could not sign out. Try again.','error');}}
  const serverMode=data?.server?.mode==='server';const gs=gatewayState(data??undefined);
  // The first key that can actually be used: a disabled or expired first key made Overview and Playground fail with 401.
  const usable=(k:{enabled:boolean;expiresAt?:number;budget?:number;used?:number})=>k.enabled&&(!k.expiresAt||k.expiresAt>Date.now())&&!(k.budget&&(k.used||0)>=k.budget);
  // The default key when it can be used, else the first key that can.
  const usableKey=data?.settings.keys.find(k=>k.id===data.settings.defaultKeyId&&usable(k))||data?.settings.keys.find(usable);const key=usableKey?.value||'';
  if(auth==='checking')return <div className="loading"><Loader2 className="spin"/> Starting…</div>;
  if(auth==='login')return <Login onDone={()=>setAuth('ok')}/>;
  const jump=(section:string)=>{setDestination('');requestAnimationFrame(()=>setDestination(section));setPage('Settings');};
  const providersOn=data?.settings.providers.some(p=>p.enabled);
  const agentOpen=page==='Agent'&&data?.server?.mode==='desktop';
  const toastEl=toast&&<div key={toast.seq} className={`toast ${toast.kind}${desktop.compact||agentOpen?' centered':''}`} role={toast.kind==='error'?'alert':'status'}>{toast.kind==='error'?<AlertCircle size={18}/>:<CheckCircle2 size={18}/>}<span>{toast.message}</span><button className="icon-button" aria-label="Dismiss notification" onClick={()=>setToast(null)}><X size={15}/></button></div>;
  // The compact portrait view of the Windows app replaces the whole dashboard layout.
  const leaveCompact=(target?:MiniTargetPage)=>{if(target){if(target==='Z.ai')zaiFrom.current=page==='Z.ai'?'Overview':page;if(target==='DeepAI')deepaiFrom.current=page==='DeepAI'?'Overview':page;if(target==='Freebuff')freebuffFrom.current=page==='Freebuff'?'Overview':page;setPage(target);}desktop.setCompact(false);};
  const compactView=desktop.compact&&(data?<MiniView data={data} base={base} apiKey={key} busy={!!pending} copy={copy} notice={setNotice} zaiAvail={zaiAvail} deepaiAvail={deepaiAvail} freebuffAvail={freebuffAvail} onRoute={id=>void act('route','/admin/settings',{routeId:id},'Route changed')} onRotate={v=>void act('rotate','/admin/settings',{rotate:v},v?'Route rotation on':'Route rotation off')} pinned={desktop.pinned} onPin={desktop.setPinned} onFull={leaveCompact} onRefresh={refresh} onToggle={()=>void act('gateway','/admin/settings',{enabled:!data.settings.enabled},data.settings.enabled?'Gateway paused':'Gateway resumed')}/>:<div className="loading"><Loader2 className="spin"/> Loading…</div>);
  // The Agent is a workspace of its own: it takes the whole window, and its back button returns to the page it was opened from.
  // Z.ai is its own workspace: it replaces the whole shell, sidebar included,
  // and its back button restores the page it was opened from.
  const poolOpen=(page==='WorkBuddy'||page==='QwenWork')&&!!data;
  const zaiOpen=page==='Z.ai'&&!!data;
  const deepaiOpen=page==='DeepAI'&&!!data;
  const freebuffOpen=page==='Freebuff'&&!!data;
  const zaiProvider=data?.settings.providers.find(p=>p.kind==='zai');
  const deepaiProvider=data?.settings.providers.find(p=>p.kind==='deepai');
  const freebuffProvider=data?.settings.providers.find(p=>p.kind==='freebuff');
  const qwenProvider=data?.settings.providers.find(p=>p.kind==='qwenwork');
  const workbuddyProvider=data?.settings.providers.find(p=>p.kind==='workbuddy');
  const enableProvider=(p:Provider|undefined,label:string)=>{if(!p)return;void act('provider','/admin/providers',{...p,enabled:true},`${label} enabled`).then(ok=>{if(ok&&!(p.kind==='workbuddy'&&!(data?.poolCounts?.workbuddy)))void act('discover','/admin/discover',{providerId:p.id},'Model catalog refreshed');});};
  const qwenReady=data?.poolCounts?.qwenwork??0;
  const workbuddyReady=data?.poolCounts?.workbuddy??0;
  const poolNavItems=[
    {id:'Z.ai' as Page,label:'Z.ai',Icon:Bot,ready:zaiReady,enabled:!!zaiProvider?.enabled,present:true,order:0,title:'Z.ai accounts, signups, verification inbox, and claims',ariaLabel:`Z.ai (${zaiReady} ready)`,onClick:()=>{zaiFrom.current=page;setPage('Z.ai');}},
    {id:'DeepAI' as Page,label:'DeepAI',Icon:Cpu,ready:deepaiReady,enabled:!!deepaiProvider?.enabled,present:true,order:1,title:'DeepAI Code accounts, PKCE sign-in, Theos quotas, and inference settings',ariaLabel:`DeepAI (${deepaiReady} ready)`,onClick:()=>{deepaiFrom.current=page;setPage('DeepAI');}},
    {id:'QwenWork' as Page,label:'QwenWork',Icon:CloudCog,ready:qwenReady,enabled:!!qwenProvider?.enabled,present:!!qwenProvider,order:2,title:'QwenWork accounts and models',ariaLabel:`QwenWork (${qwenReady} ready)`,onClick:()=>setPage('QwenWork')},
    {id:'WorkBuddy' as Page,label:'WorkBuddy',Icon:BriefcaseBusiness,ready:workbuddyReady,enabled:!!workbuddyProvider?.enabled,present:!!workbuddyProvider,order:3,title:'WorkBuddy models and account health',ariaLabel:`WorkBuddy (${workbuddyReady} ready)`,onClick:()=>setPage('WorkBuddy')},
    {id:'Freebuff' as Page,label:'Freebuff',Icon:FolderCode,ready:freebuffReady,enabled:!!freebuffProvider?.enabled,present:!!freebuffProvider,order:4,title:'Freebuff credentials, Workspace Agent, and Device Worker',ariaLabel:`Freebuff (${freebuffReady} ready)`,onClick:()=>{freebuffFrom.current=page;setPage('Freebuff');}},
  ].filter(item=>item.present&&item.id!==page).sort((a,b)=>Number(b.enabled)-Number(a.enabled)||(b.ready-a.ready)||(a.order-b.order));
  const connection=(error||offline)&&<div className="error-banner connection-status" role="status">
    <AlertCircle size={18}/><span>
      {offline?'Network offline. Local tools may still work.':error}
      {error?' Reconnecting to the gateway automatically.':' Checking again when the network returns.'}
      {error&&data?' Showing the last known state.':''}
    </span>
    {error&&<Button onClick={refresh}>Reconnect</Button>}
  </div>;
  const pools=[zaiProvider,deepaiProvider,qwenProvider,workbuddyProvider,freebuffProvider];
  const currentPool=pools[poolNames.findIndex(name=>name===page)];
  const totals=[zaiAvail?.total,deepaiAvail?.total,data?.poolCounts?.qwenTotal,data?.poolCounts?.workbuddyTotal,freebuffAvail?.total];
  const counts=[zaiReady,deepaiReady,qwenReady,workbuddyReady,freebuffReady];
  const problems=poolNames.flatMap((name,i)=>{
    if(name==='Freebuff'&&(freebuffAvail?.workspaceEnabled||freebuffAvail?.deviceWorkerRunning))return [];
    return pools[i]?.enabled&&totals[i]!=null&&!counts[i]?[{name,message:totals[i]?'No accounts ready. Check quota, sign-in or paused accounts.':'Add your first account.'}]:[];
  });
  return <>{data&&connect&&<ClientConnect data={data} base={base} defaultKey={usableKey?.id} initial={connect} copy={copy} close={()=>setConnect('')}/>}{(desktop.compact||agentOpen||zaiOpen||deepaiOpen||freebuffOpen||poolOpen)&&connection}{shortcuts&&!desktop.compact&&<ShortcutHelp desktop={desktop.available} close={()=>setShortcuts(false)}/>}{menu&&data&&!desktop.compact&&<CommandMenu close={()=>setMenu(false)} commands={[
    {label:'Keyboard shortcuts',keywords:'hotkeys help',run:()=>setShortcuts(true)},
    {label:'Setup wizard',run:()=>{remember('setup','started');setFinished(false);setPage('Overview');window.scrollTo(0,0);}},
    {label:'Connect your client',keywords:'Claude Code Cursor OpenAI Codex OpenCode curl configuration',run:()=>setConnect(selectedModel)},
    {label:'Recent failed requests',keywords:'errors',run:()=>{showFailures(true);setPage('Requests');}},
    {label:'Copy base URL',run:()=>void copy(base)},
    {label:'Enable a provider',run:()=>setPage('Providers')},
    {label:'Try a request',run:()=>setPage(providersOn?'Playground':'Providers')},
    {label:'Refresh model catalog',run:()=>void act('discover','/admin/discover',{},'Model catalog refreshed')},
    ...Object.keys(descriptions).filter(p=>p!=='Agent'||agentOpen||data.server.mode==='desktop').map(p=>({label:p,run:()=>setPage(p as Page)})),
    ...data.models.map(m=>({label:'Try '+m.id,keywords:m.name+' model playground',run:()=>{setSelectedModel(m.id);setPage('Playground');}})),
    ...Object.entries(sections).filter(([n])=>n==='Desktop app'?desktop.available:!['Security','HTTPS'].includes(n)||serverMode)
      .map(([n,keywords])=>({label:'Settings / '+n,keywords,run:()=>jump(n)}))
  ]}/>}<PoolNavigation.Provider value={{page,counts,totals,active:pools.map(p=>!!p?.enabled),switchTo:setPage,route:()=>setPage('Routing'),busy:!!pending,enabled:!!currentPool?.enabled,toggle:()=>{
    if(!currentPool)return;
    if(currentPool.enabled)void act('provider','/admin/providers',{...currentPool,enabled:false},page+' disabled');
    else enableProvider(currentPool,page);
  }}}>{compactView}{!desktop.compact&&agentOpen&&<AgentApp onBack={()=>setPage(lastPage.current)}/>}{!desktop.compact&&zaiOpen&&data&&<div className="zai-enter"><ZaiArea data={data} notice={setNotice} onBack={()=>{void reloadZaiAvail();setPage(providerFrom.current);}} goDoctor={()=>setPage('Doctor')} goRouting={()=>setPage('Routing')} enablePending={pending==='provider'} onEnable={zaiProvider&&!zaiProvider.enabled?()=>enableProvider(zaiProvider,'Z.ai provider'):undefined} onRefresh={()=>{void refresh();void reloadZaiAvail();}} onDiscover={()=>{void act('discover','/admin/discover',zaiProvider?{providerId:zaiProvider.id}:{},'Model catalog refreshed');}}/></div>}{!desktop.compact&&deepaiOpen&&data&&<div className="zai-enter"><DeepaiArea data={data} notice={setNotice} onBack={()=>{void reloadDeepaiAvail();setPage(providerFrom.current);}} enablePending={pending==='provider'} onEnable={deepaiProvider&&!deepaiProvider.enabled?()=>enableProvider(deepaiProvider,'DeepAI Code provider'):undefined} onRefresh={()=>{void refresh();void reloadDeepaiAvail();}} onDiscover={()=>{void act('discover','/admin/discover',deepaiProvider?{providerId:deepaiProvider.id}:{},'Model catalog refreshed');}}/></div>}{!desktop.compact&&freebuffOpen&&data&&<div className="zai-enter"><FreebuffArea data={data} notice={setNotice} onBack={()=>{void reloadFreebuffAvail();setPage(providerFrom.current);}} goRouting={()=>setPage('Routing')} enablePending={pending==='provider'} onEnable={freebuffProvider&&!freebuffProvider.enabled?()=>enableProvider(freebuffProvider,'Freebuff provider'):undefined} onRefresh={()=>{void refresh();void reloadFreebuffAvail();}} onDiscover={()=>{void act('discover','/admin/discover',freebuffProvider?{providerId:freebuffProvider.id}:{},'Model catalog refreshed');}}/></div>}{!desktop.compact&&poolOpen&&data&&<div className="zai-enter"><WorkbuddyArea kind={page==='QwenWork'?'qwenwork':'workbuddy'} data={data} notice={setNotice} act={act} pending={pending} back={()=>setPage(providerFrom.current)} onRefresh={refresh} play={id=>{setSelectedModel(id);setPage('Playground');}}/></div>}</PoolNavigation.Provider><div className="app-shell" style={desktop.compact||agentOpen||zaiOpen||deepaiOpen||freebuffOpen||poolOpen?{display:'none'}:undefined}>
    <Sidebar page={page} data={data} go={setPage} search={()=>setMenu(true)} signOut={signOut}/>
    <main><button className="skip-main" onClick={()=>document.getElementById('page-title')?.focus()}>Skip to page content</button>{poolNavItems.length>0&&<div className="provider-dock-wrap"><nav className="provider-topbar" aria-label="Provider workspaces">{poolNavItems.map(({id,label,Icon,ready,enabled,title,ariaLabel,onClick})=><button key={id} type="button" className={`provider-tab ${enabled?'is-enabled':'is-disabled'}`} aria-label={ariaLabel} title={title} onClick={onClick}><span className="provider-tab-dot" aria-hidden="true"/><Icon size={14} aria-hidden="true"/><span>{label}</span>{ready>0&&<i className="provider-tab-count">{ready}</i>}</button>)}</nav></div>}<header className="page-header"><div><div className="breadcrumb">Workspace <ChevronRight size={13}/> {inRouting(page)&&page!=='Routing'&&<>Routing <ChevronRight size={13}/> </>}{(page==='Z.ai'||page==='DeepAI'||page==='Freebuff')&&<>Providers <ChevronRight size={13}/> </>}{page}</div><h1 id="page-title" tabIndex={-1}>{page}</h1><p>{descriptions[page]}</p></div><div className="header-actions">{desktop.available&&<Button className="icon-only" onClick={()=>desktop.setCompact(true)} title="A small window to keep beside your work (Ctrl+Shift+M)" aria-label="Compact view"><Minimize2 size={15}/></Button>}{data&&<NotificationsMenu review={message=>{const target=poolNames.find(name=>message.toLowerCase().includes(name.toLowerCase()));if(target)setPage(target);else{showFailures(true);setPage('Requests');}}} unread={data.notices||0} onChange={refresh}/>}{data&&(gs.state==='attention'?<button className="health-action" title={data.ready.issues[0]?.message} aria-label={(setup?'Finish setup':'Open checklist')+' — '+(data.ready.issues[0]?.message||'Gateway needs attention')} onClick={()=>{setPage('Overview');window.scrollTo(0,0);}}>{setup?'Finish setup':'Open checklist'}</button>:<Badge state={gs.badge}>{gs.label}</Badge>)}<Button disabled={!data||!!pending} onClick={()=>act('gateway','/admin/settings',{enabled:!data?.settings.enabled},data?.settings.enabled?'Gateway paused':'Gateway resumed')}>{data?.settings.enabled?<Pause size={15}/>:<Play size={15}/>} {data?.settings.enabled?'Pause gateway':'Resume gateway'}</Button></div></header>

      {connection}
      {data&&<UpdateBanner updates={updates} openSettings={()=>{setPage('Settings');window.scrollTo(0,0);}}/>}
      {!data?<div className="loading"><Loader2 className="spin"/> Loading your workspace…</div>:<div className="page-content">
        {page==='Overview'&&setup&&<Setup connect={setConnect} data={data} go={setPage} base={base} apiKey={key} copy={copy} pending={pending} perform={action} finish={()=>{remember('setup','done');setFinished(true);}}/>}
        {page==='Overview'&&!!data.inboxWarnings?.length&&<section className="section-block pool-attention">{data.inboxWarnings.map(kind=>{
          const name=kind==='zai'?'Z.ai':'QwenWork';
          return <div key={kind}><strong>{name}</strong><span>Verify the configured inbox before using email sign-in.</span><Button onClick={()=>{remember(kind+'-tab','Email setup');setPage(name);}}>Check email setup</Button></div>;
        })}</section>}
        {page==='Overview'&&problems.length>0&&<section className="section-block pool-attention"><h2>Needs attention</h2>{problems.map(({name,message})=><div key={name}><strong>{name}</strong><span>{message}</span><Button onClick={()=>{remember(name.replace('.','').toLowerCase()+'-tab','Accounts');setPage(name);}}>Review {name}</Button></div>)}</section>}
        {page==='Overview'&&<Overview connect={()=>setConnect(selectedModel)} busy={!!pending} setup={setup} data={data} base={base} apiKey={key} keyName={usableKey?.name||''} onKeySaved={m=>{setNotice(m);void refresh();}} copy={copy} page={setPage} onManageKeys={()=>jump('Client keys')} run={()=>{setSelectedModel('auto');setPage('Playground');}} act={act}/>}
        {page==='Models'&&<Models data={data} pending={pending} act={act} select={id=>{setSelectedModel(id);setPage('Playground');}}/>}
        {page==='Chains'&&<ChainsPage data={data} copy={copy} notice={setNotice} refresh={refresh} tryChain={name=>{setSelectedModel(name);setPage('Playground');}}/>}
        {page==='Providers'&&<Providers openQwen={()=>setPage('QwenWork')} openWorkbuddy={()=>setPage('WorkBuddy')} data={data} act={act} action={action} pending={pending} openZai={()=>{zaiFrom.current='Providers';setPage('Z.ai');}} openDeepai={()=>{deepaiFrom.current='Providers';setPage('DeepAI');}} openFreebuff={()=>{freebuffFrom.current='Providers';setPage('Freebuff');}}/>}

        {page==='Doctor'&&<DoctorPage notice={setNotice}/>}
        {page==='Proxies'&&<Proxies go={setPage} data={data} action={action} notice={setNotice} refresh={refresh}/>}
        {(page==='Relays'||page==='Routing')&&<Routes data={data} act={act} action={action} pending={pending} relayOnly={page==='Relays'} notice={setNotice} refresh={refresh} go={setPage}/>}
        {page==='WARP'&&<WarpPanel notice={setNotice} onChanged={refresh}/>}
        {page==='Psiphon'&&<PsiphonPanel notice={setNotice} onChanged={refresh}/>}
        {page==='Surfshark'&&<SurfsharkPanel notice={setNotice} onChanged={refresh}/>}
        {page==='Tor'&&<TorPanel notice={setNotice} onChanged={refresh}/>}
        {page==='Lantern'&&<LanternPanel notice={setNotice} onChanged={refresh}/>}
        {page==='URnetwork'&&<UrnetworkPanel notice={setNotice} onChanged={refresh}/>}
        {page==='Mullvad'&&<VpnClientPanel client="mullvad" notice={setNotice} onChanged={refresh}/>}
        {page==='Windscribe'&&<VpnClientPanel client="windscribe" notice={setNotice} onChanged={refresh}/>}
        <div hidden={page!=='Playground'}><Playground enableProvider={()=>setPage('Providers')} active={page==='Playground'&&!desktop.compact&&!agentOpen&&!zaiOpen&&!deepaiOpen&&!freebuffOpen} data={data} apiKey={key} model={selectedModel} setModel={setSelectedModel} refresh={refresh} notice={setNotice}/></div>
        {page==='Requests'&&<RequestPage failed={failuresOnly} go={setPage} retry={id=>{setSelectedModel(id);setPage('Playground');}} data={data} act={act}/>}
        {page==='Usage'&&<UsagePage/>}
        {page==='Logs'&&<LogsPage/>}
        {page==='MCP'&&<McpPage data={data} copy={copy} notice={setNotice}/>}
        {page==='Settings'&&<><SettingsSearch target={destination}/><SectionNav label="Settings sections"/><details open data-set="Updates"><summary>Updates</summary><UpdatesPanel updates={updates}/></details><details open data-set="Appearance"><summary>Appearance</summary><AppearancePanel/></details>{desktop.available&&<details open data-set="Desktop app"><summary>Desktop app</summary><DesktopPanel/></details>}<Preferences key={settingsVersion} data={data} act={act} copy={copy} pending={pending} notice={setNotice} refresh={refresh} onSignedOut={signOut}/><details open data-set="Backup"><summary>Backup</summary><BackupPanel notice={setNotice} refresh={async()=>{await refresh();setSettingsVersion(v=>v+1);}} needsPassword={data.server?.mode==='server'}/></details></>}
        {page==='Guide'&&<Guide go={setPage}/>}
      </div>}
      <footer className="app-footer"><span><Shield size={12}/> Local-first. No request content in activity logs.</span><span className="footer-right"><a className="footer-sponsor" href={NEXAMODEL_URL} target="_blank" rel="noopener noreferrer" title="Sponsored by NexaModel"><NexaLogo size={14} tone="page"/><span>Sponsored by <strong>NexaModel</strong></span><ArrowUpRight size={12}/></a><span className="footer-separator">/</span><span>Bun {data?.runtime||'-'} <span className="footer-separator">/</span> Local model gateway</span></span></footer>
    </main>
  </div>{toastEl}</>;
}

function Overview({connect,busy,setup,data,base,apiKey,keyName,onKeySaved,copy,page,onManageKeys,run,act}:{connect:()=>void;busy:boolean;setup:boolean;data:Snapshot;base:string;apiKey:string;keyName:string;onKeySaved:(message:string)=>void;copy:(x:string)=>void;page:(x:Page)=>void;onManageKeys:()=>void;run:()=>void;act:(name:string,path:string,body?:unknown,success?:string)=>Promise<boolean>}){
  const [creating,setCreating]=useState(false);const {data:metrics}=usePoll<OverviewMetrics>('/admin/metrics?view=overview',10000);const [hideSponsor,setHideSponsor]=useState(()=>{try{return localStorage.getItem('polygate-hide-nexamodel-card')==='1';}catch{return false;}});const dismissSponsor=()=>{setHideSponsor(true);try{localStorage.setItem('polygate-hide-nexamodel-card','1');}catch{}};
  return <>
    <div className="overview-actions" role="group" aria-label="Quick actions">
      <Button onClick={()=>page('Providers')}><Server size={15}/>Providers</Button>
      <Button disabled={busy||!data.settings.providers.some(p=>p.enabled)} onClick={()=>void act('discover','/admin/discover',{},'Model catalog refreshed')}><RefreshCw size={15}/>Refresh models</Button>
      <Button onClick={()=>page('Requests')}><Activity size={15}/>Requests</Button>
      <Button onClick={()=>page('Doctor')}><Stethoscope size={15}/>Doctor</Button>
    </div>
    {!setup&&<DayTicket data={data} metrics={metrics} go={page}/>}
    <section className="connection-panel"><div className="connection-heading"><div className="section-title"><Code2 size={19}/><h2>Connect your client</h2></div><Button onClick={connect}>Client configuration</Button></div><div className="connection-fields"><div><span className="input-caption">Base URL</span><button className="copy-value" onClick={()=>copy(base)}><code>{base}</code><Copy size={15}/></button></div><div><span className="input-caption">API key</span>{apiKey?<button className="copy-value" onClick={()=>copy(apiKey)} title="Copy this key"><span className="connection-key"><KeyRound size={15}/><b>{keyName}</b><small>default key</small></span><Copy size={15}/></button>:<div className="copy-value empty"><span className="connection-key"><KeyRound size={15}/><b>No key can be used</b><small>create one, or check Settings</small></span></div>}</div><div className="connection-actions"><Button onClick={()=>setCreating(true)}><Plus size={15}/>Create API key</Button>{data.settings.providers.some(p=>p.enabled)?<Button variant="primary" disabled={!apiKey} onClick={run}><Play size={15}/> Try a request</Button>:!setup&&<Button variant="primary" onClick={()=>page('Providers')}>Enable a provider</Button>}</div></div><p className="connection-note subtle">Give each client its own key, with its own limits and models. <button type="button" className="text-button" onClick={onManageKeys}>Manage keys <ChevronRight size={14}/></button></p>{creating&&<KeyDialog data={data} copy={copy} onClose={()=>setCreating(false)} onSaved={onKeySaved}/>}</section>
    {(!setup||data.settings.providers.some(p=>p.enabled))&&<RecoveryChecklist data={data} act={act} go={p=>page(p as Page)}/>}
    {setup&&<DayTicket data={data} metrics={metrics} go={page}/>}
    <div className="overview-pair"><ProviderHealth data={data} metrics={metrics} go={page}/><Failures metrics={metrics} go={page}/></div>
    <div className="overview-layout"><div className="overview-main"><section className="section-block request-section"><div className="section-top"><h2>Recent requests</h2><button className="text-button" onClick={()=>page('Requests')}>View all <ChevronRight size={14}/></button></div><Logs rows={data.logs} compact/></section><MetricsPanel/></div>
      <aside className="overview-rail"><ClientsSummary metrics={metrics} go={page}/><GatewayFacts data={data} metrics={metrics}/></aside></div>{!hideSponsor&&<section className="sponsor-card" aria-label="Sponsored provider NexaModel"><NexaLogo size={32} tone="page"/><div className="sponsor-card-copy"><strong>NexaModel <span className="inline-label">Sponsored</span></strong><p>Unified OpenAI &amp; Anthropic API for Claude, GPT, Gemini, Grok &amp; DeepSeek — reliable fallback alongside your free pools.</p></div><div className="sponsor-card-actions"><Button onClick={()=>page('Providers')}>Configure in Providers</Button><a className="button" href={NEXAMODEL_URL} target="_blank" rel="noopener noreferrer">Visit NexaModel <ArrowUpRight size={14}/></a><button type="button" className="icon-button" aria-label="Dismiss sponsor card" title="Hide this card" onClick={dismissSponsor}><X size={15}/></button></div></section>}
  </>;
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
  const [favorites,setFavorites]=useState<string[]>(()=>{try{const ids=JSON.parse(recall('favorites'));return Array.isArray(ids)?ids:[];}catch{return [];}});
  const [collection,setCollection]=useState('all');
  const recent=new Set(data.logs.slice().sort((a,b)=>b.time-a.time).map(l=>l.model));
  const rows=data.models.filter(m=>(collection==='all'||(collection==='favorites'?favorites.includes(m.id):recent.has(m.id)))&&(m.id+' '+m.name).toLowerCase().includes(query.toLowerCase())&&(state==='all'||m.state===state)&&(shown==='all'||m.providerId===shown));
  if(collection==='recent'){const order=[...recent];rows.sort((a,b)=>order.indexOf(a.id)-order.indexOf(b.id));}
  return <><ProviderChecks data={data} act={act} pending={pending}/><section className="section-block"><div className="section-toolbar"><div className="search"><Search size={16}/><input aria-label="Search models" placeholder="Search models…" value={query} onChange={e=>setQuery(e.target.value)}/></div><Select aria-label="Provider" value={shown} onChange={pickProvider}><option value="all">All providers ({data.models.length})</option>{providers.map(p=><option key={p.id} value={p.id}>{p.name} ({p.count})</option>)}</Select><Select aria-label="Model collection" value={collection} onChange={setCollection}><option value="all">All models</option><option value="favorites">Favorites</option><option value="recent">Recently used</option></Select><Select aria-label="Model availability"  value={state} onChange={v=>setState(v)}><option value="all">All availability</option>{['available','unchecked','cooldown','unavailable'].map(s=><option key={s}>{s}</option>)}</Select><span className="toolbar-spacer"/><span className="subtle">{rows.length} models</span><Button disabled={!!pending} onClick={()=>act('discover','/admin/discover',{},'Model catalog refreshed')}><RefreshCw size={15} className={pending==='discover'?'spin':''}/>Refresh catalog</Button></div>
    {rows.length?<div className="table-wrap"><table className="models-table"><thead><tr><th>Model</th><th>Provider</th><th>Availability</th><th>Capabilities</th><th className="numeric">Latency</th><th className="numeric">Priority</th><th/></tr></thead><tbody>{rows.map(m=>{const cleanErr=readableModelError(m.error);return <tr key={m.id}><td><button className="icon-button favorite" aria-label={'Favorite '+m.id} aria-pressed={favorites.includes(m.id)} onClick={()=>{
      const next=favorites.includes(m.id)?favorites.filter(id=>id!==m.id):[...favorites,m.id];
      setFavorites(next);remember('favorites',JSON.stringify(next));
    }}><Star size={16} fill={favorites.includes(m.id)?'currentColor':'none'}/></button><strong className="model-name">{m.name}</strong><small className="mono muted">{m.id}</small></td><td>{data.settings.providers.find(p=>p.id===m.providerId)?.name||m.providerId}</td><td><Badge state={m.state}/>{m.state==='cooldown'&&<><small className="muted">Retry after {time(m.cooldownUntil)}</small>{cleanErr&&<small className="amber model-why" title={m.error}>{cleanErr}</small>}</>}{m.state==='unavailable'&&cleanErr&&<small className="muted model-why" title={m.error}>{cleanErr}</small>}{m.state==='unchecked'&&!!m.checkedAt&&!!cleanErr&&<><small className="amber model-why" title={m.error}>{cleanErr}</small><small className="muted model-meta">{m.lastStatus?`HTTP ${m.lastStatus} · `:''}No answer {when(m.checkedAt)} · {m.okAt?`Last answered ${when(m.okAt)}`:'Still in use'}</small></>}</td><td><div className="capabilities">{m.tools&&<span>Tools</span>}{m.reasoning&&<span>Reasoning</span>}{m.context>0&&<span>{Math.round(m.context/1000)}k context</span>}</div></td><td className="numeric mono">{ms(m.latency)}</td><td className="numeric"><input key={`${m.id}:${m.priority}`} className="priority-input" aria-label={'Priority for '+m.id} type="number" min="0" max="1000" defaultValue={m.priority} onKeyDown={e=>{if(e.key==='Enter')e.currentTarget.blur();}} onBlur={async e=>{const el=e.currentTarget;if(el.value.trim()===''||!Number.isFinite(Number(el.value))){el.value=String(m.priority);return;}if(Number(el.value)!==m.priority&&!await act('priority','/admin/model',{id:m.id,priority:Number(el.value)}))el.value=String(m.priority);}}/></td><td><div className="row-actions">{pending==='probe:'+m.id?<Button onClick={checker.cancel} title="Stop this check"><Loader2 size={14} className="spin"/>Cancel</Button>:<Button disabled={!!pending||m.cooldownUntil>Date.now()} title={m.cooldownUntil>Date.now()?`On cooldown until ${time(m.cooldownUntil)}`:'Check model availability'} onClick={()=>act('probe:'+m.id,'/admin/probe',{id:m.id},'Availability checked',checker.start())}><Activity size={14}/>Check</Button>}<button className="icon-button" aria-label={'Try '+m.name} onClick={()=>select(m.id)}><Terminal size={16}/></button></div></td></tr>;})}</tbody></table></div>:<Empty title={collection==='favorites'?'No matching favorites':collection==='recent'?'No recent matches':query||state!=='all'||shown!=='all'?'No matching models':'Discover your models'}>{collection==='favorites'?'Select the star beside a model to save it here.':collection==='recent'?'Models from your request history appear here.':'Refresh the catalog to load the provider’s current model list. A listed model is unchecked until it answers a request.'}</Empty>}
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
function Providers({data,act,action,pending,openZai,openDeepai,openFreebuff,openWorkbuddy,openQwen}:{openQwen:()=>void;openWorkbuddy:()=>void;data:Snapshot;act:Function;action:Function;pending:string;openZai:()=>void;openDeepai:()=>void;openFreebuff:()=>void}){
  const [search,setSearch]=useState('');
  const [enabledOnly,setEnabledOnly]=useState(false);
  const matches=data.settings.providers.filter(p=>(!enabledOnly||p.enabled)&&[p.name,p.kind,p.id].join(' ').toLowerCase().includes(search.trim().toLowerCase()));
  const [adding,setAdding]=useState(false);const [addingPreset,setAddingPreset]=useState<ProviderPreset|undefined>(undefined);const isNexa=(p:Provider)=>p.id==='nexamodel'||/^https?:\/\/api\.nexamodel\.app\b/i.test(p.baseUrl);
  const {confirm,dialog}=useConfirm();const [routing,setRouting]=useState<Provider|null>(null);const [editing,setEditing]=useState<Provider|null>(null);
  return <>{dialog}{editing&&<ProviderEditDialog provider={editing} onClose={()=>setEditing(null)} onSave={async(changes,reload)=>{const ok=await act('provider','/admin/providers',{...editing,...changes},'Provider saved');if(ok&&reload)await act('discover','/admin/discover',{},'Model catalog refreshed');return ok;}}/>}{routing&&<ProviderRoutesDialog provider={routing} data={data} onClose={()=>setRouting(null)} onSave={routes=>act('provider','/admin/providers',{...routing,routes},'Routes saved')}/>}<div className="section-toolbar plain"><span className="subtle">{data.settings.providers.filter(p=>p.enabled).length} enabled providers</span><span className="toolbar-spacer"/><Button variant="primary" onClick={()=>{setAddingPreset(undefined);setAdding(true);}}><Plus size={15}/>Add provider</Button></div>
    <div className="settings-search"><input type="search" aria-label="Search providers" placeholder="Search providers…" value={search} onChange={e=>setSearch(e.target.value)}/><label><input type="checkbox" checked={enabledOnly} onChange={e=>setEnabledOnly(e.target.checked)}/> Enabled only</label></div>
    {!matches.length&&<p role="status">No providers match these filters. <button className="text-button" onClick={()=>{setSearch('');setEnabledOnly(false);}}>Clear filters</button></p>}
    <div className="provider-list provider-cards">{matches.map(p=><section key={p.id} className="provider-row" data-enabled={p.enabled}><div className={'provider-symbol '+(p.kind==='free'||p.kind==='kilo'||p.kind==='zai'||p.kind==='deepai'||p.kind==='freebuff'||isNexa(p)?'accent':'')}>{isNexa(p)?<NexaLogo size={24} tone="page"/>:<Server size={23}/>}</div><div className="provider-description"><h2>{p.name} {(p.kind==='free'||p.kind==='kilo'||p.kind==='zai'||p.kind==='deepai'||p.kind==='workbuddy'||p.kind==='qwenwork'||p.kind==='freebuff')&&<span className="inline-label">Built in</span>}{p.id==='nexamodel'&&<span className="inline-label">OpenAI &amp; Anthropic</span>}</h2><p>{p.kind==='free'?'Source-derived identity, tool schemas, sessions, and Free model discovery.':p.kind==='kilo'?'Free chat models from Kilo Gateway. No account needed; Kilo limits anonymous use per network address.':p.kind==='zai'?'GLM-5.4 and GLM-5.3-Flash from your Z.ai coding-plan accounts. Pooled auto-rotation is on by default (or switch to single active account).':p.kind==='qwenwork'?'Sign in to QwenWork, manage quota and import chat models.':p.kind==='workbuddy'?'Sign in to WorkBuddy and choose CN or Global chat models. Check availability and credit rates before sending a request.':p.kind==='deepai'?'Pooled DeepAI Code models (Chat & Responses) with PKCE OAuth, Theos quota rotation, context compaction, and speech/search extensions.':p.kind==='freebuff'?'Freebuff accounts (Cookie & PAT), 20-model catalog, experimental Desktop 0.0.199 Workspace Agent (/v1/agent/turns), and sandboxed Device Worker.':p.id==='nexamodel'?'Unified API gateway for Claude, GPT, Gemini, Grok & DeepSeek (OpenAI & Anthropic compatible). Enter your nxm_ API key below, or add extra keys for other NexaModel groups.':p.baseUrl}</p><div className="provider-meta"><span>{p.kind==='free'?'OpenCode Free':p.kind==='kilo'?'Kilo free models':p.kind==='zai'?'Z.ai coding plan':p.kind==='qwenwork'?'QwenWork accounts':p.kind==='workbuddy'?'WorkBuddy accounts':p.kind==='deepai'?'DeepAI Code pool':p.kind==='freebuff'?'Freebuff & Workspace':p.kind==='opencode'?'OpenCode server (v1 REST)':isNexa(p)?'OpenAI & Anthropic compatible':'OpenAI compatible'}</span><span>{data.models.filter(m=>m.providerId===p.id).length} models</span></div><details className="provider-options"><summary>{p.id==='nexamodel'||p.kind==='kilo'?'API key and routing':'Routing options'}</summary>{p.kind==='zai'?<ZaiRoutePick p={p} data={data} act={act}/>:<div className="provider-route"><span>Route: <b>{providerRouteText(p,data)}</b></span><button type="button" className="text-button" onClick={()=>setRouting(p)}>Change</button></div>}{p.kind==='kilo'&&<KiloKey p={p} act={act} pending={pending}/>}{p.id==='nexamodel'&&<NexaModelKey p={p} act={act} pending={pending} onAddAnother={()=>{setAddingPreset(nextNexaModelPreset(data.settings.providers));setAdding(true);}}/>}</details>{p.kind==='qwenwork'&&<div className="provider-route"><button type="button" className="text-button" onClick={openQwen}>Open QwenWork <ArrowRight size={14}/></button></div>}{p.kind==='workbuddy'&&<div className="provider-route"><button type="button" className="text-button" onClick={openWorkbuddy}>Open WorkBuddy <ArrowRight size={14}/></button></div>}{p.kind==='zai'&&<div className="provider-route"><span>Accounts, signups, inbox, and claims live in the Z.ai area.</span><button type="button" className="text-button" onClick={openZai}>Open <ArrowRight size={14}/></button></div>}{p.kind==='deepai'&&<div className="provider-route"><span>Accounts, PKCE sign-in, Theos quotas, and inference settings live in the DeepAI area.</span><button type="button" className="text-button" onClick={openDeepai}>Open <ArrowRight size={14}/></button></div>}{p.kind==='freebuff'&&<div className="provider-route"><span>Credentials, Workspace Agent, and Device Worker live in the Freebuff area.</span><button type="button" className="text-button" onClick={openFreebuff}>Open <ArrowRight size={14}/></button></div>}</div><div className="provider-controls"><Toggle checked={p.enabled} onChange={enabled=>p.kind==='qwenwork'&&enabled?openQwen():p.kind==='workbuddy'&&enabled?openWorkbuddy():act('provider','/admin/providers',{...p,enabled},enabled?'Provider enabled':'Provider disabled').then((ok:boolean)=>{if(ok&&enabled&&(p.kind==='zai'||p.kind==='deepai'||p.kind==='freebuff'||(isNexa(p)&&p.apiKey)))void act('discover','/admin/discover',{providerId:p.id},'Model catalog refreshed');})} label={p.enabled?'Enabled':'Disabled'} name={p.name}/><div className="provider-actions">{(p.kind==='openai'||p.kind==='opencode')&&<button className="icon-button" aria-label={'Edit '+p.name} title="Edit" onClick={()=>setEditing(p)}><Pencil size={16}/></button>}{p.id!=='opencode'&&p.id!=='kilo'&&p.id!=='zai'&&p.id!=='deepai'&&p.id!=='nexamodel'&&p.kind!=='qwenwork'&&p.kind!=='workbuddy'&&p.kind!=='freebuff'&&<button className="icon-button danger" aria-label={'Delete '+p.name} onClick={async()=>{if(await confirm(<>Delete provider <strong>{p.name}</strong>? Its {data.models.filter(m=>m.providerId===p.id).length} models leave the catalog, and any chain that uses them skips them. Your client keys are not affected.</>,{title:'Delete provider',confirm:'Delete provider'}))act('delete','/admin/providers/delete',{id:p.id},'Provider removed');}}><Trash2 size={16}/></button>}</div></div></section>)}
    </div>
    {adding&&<ProviderAddDialog data={data} preset={addingPreset} onClose={()=>{setAdding(false);setAddingPreset(undefined);}} onSave={async body=>{const ok=await act('provider','/admin/providers',body,'Provider added');if(ok)void act('discover','/admin/discover',{},'Model catalog refreshed');return ok;}}/>}
    <div className="note"><Shield size={17}/><p>Compatible provider keys are stored in the local encrypted settings vault. The built-in Free provider sends public credentials; your client API key is never forwarded upstream. The optional real-server adapter sends text conversation snapshots and does not run native client tools.</p></div></>;
}

function Proxies({action,notice,refresh,go,data}:{action:Function;notice:Notice;refresh:()=>void;go:(p:Page)=>void;data:Snapshot}){
  return <PoolPanel notice={notice} action={action} refresh={refresh} go={go} backup={data.backup}/>;
}

// The sub-page under Routing where a route is set up, if it has one.
const settingsPage=(r:NetworkRoute):Page|undefined=>r.id==='proxy-pool'?'Proxies':r.id==='psiphon'?'Psiphon':r.id==='surfshark'?'Surfshark':r.id==='tor'?'Tor':r.id==='lantern'?'Lantern':r.id==='urnetwork'?'URnetwork':r.id==='mullvad'?'Mullvad':r.id==='windscribe'?'Windscribe':r.kind==='warp'?'WARP':r.kind==='relay'?'Relays':undefined;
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
  return <>{showDialogs}{!relayOnly&&<div className="quick-exit"><Field label="Preferred exit" hint="Direct uses your own network. Choose an enabled exit to route through it."><Select aria-label="Preferred exit" disabled={!!pending} value={data.settings.routeId} onChange={routeId=>act('route','/admin/settings',{routeId},'Gateway route updated')}>{rows.filter(r=>r.enabled||r.id===data.settings.routeId).map(r=><option key={r.id} disabled={!r.enabled} value={r.id}>{r.name}</option>)}</Select></Field></div>}{switcher}{relayOnly&&<RelayDeployBar onDeployed={refresh} onNotice={notice} saved={{vercel:!!data.settings.deployTokens?.vercel,netlify:!!data.settings.deployTokens?.netlify,cloudflare:!!data.settings.deployTokens?.cloudflare,deno:!!data.settings.deployTokens?.deno}} savedAccount={!!data.settings.deployAccounts?.cloudflare} savedDenoOrg={!!data.settings.deployAccounts?.deno} existing={data.settings.routes.filter(r=>r.kind==='relay').map(r=>/^Vercel relay ([a-z]{3}\d) /.exec(r.name)?.[1]||'').filter(Boolean)}/>}{relayOnly&&<RelayResults routes={data.settings.routes} onRemove={r=>setManaging({route:r,mode:'remove'})}/>}<div className="section-toolbar plain"><span className="subtle">{relayOnly?'Vercel · Netlify · Cloudflare · Deno · custom':'Every exit in one list. Proxies, Relays, WARP, Psiphon, Surfshark, Tor, Lantern, URnetwork, Mullvad and Windscribe are set up on their own pages under Routing.'}</span><span className="toolbar-spacer"/><Button variant="primary" onClick={()=>setAdding(!adding)}><Plus size={15}/>Add {relayOnly?'relay':'route'}</Button></div>
    <section className="route-tickets">{rows.length?rows.map((r,i)=>{const chosen=data.settings.routeId===r.id;const out=usedUp(r);return <div key={r.id} className={`route-ticket ${chosen?'chosen':''} ${out?'used':''} ${!r.enabled?'off':''}`} style={{'--stock':chosen?'var(--stock-1)':`var(--stock-${i%2+2})`} as CSSProperties}><div className="route-main"><div className="route-head"><strong className="route-name">{r.name}</strong><span className="protocol">{r.kind}</span>{r.buffered&&<small className="amber" title="Buffered: nothing arrives until the whole answer is ready, and the host may stop a long one. Fine for light, short requests; not recommended for long OpenCode sessions. Vercel is the best choice for OpenCode.">Buffered · light use</small>}</div><small className="route-where mono">{r.kind==='direct'?'Your current network connection':r.url||'Local WARP proxy'}</small>{!relayOnly&&usedByText(r,data)&&<small className="route-uses">{usedByText(r,data)}</small>}<div className="route-health">{!relayOnly&&data.routeInfo?.[r.id]?.role==='backup'&&<Badge state="neutral">Backup</Badge>}{(()=>{const info=data.routeInfo?.[r.id];if(info)return <><Badge state={info.tone}>{info.label}</Badge>{info.detail&&<small className="muted">{info.detail}</small>}</>;return <Badge state={!r.enabled?'neutral':r.status==='healthy'?'healthy':r.status?.startsWith('HTTP')?'cooldown':r.status?'error':'neutral'}>{!r.enabled?'Disabled':r.status||'Not tested'}</Badge>;})()}{r.latency?<small className="mono">{ms(r.latency)}</small>:null}{(r.cooldownUntil||0)>Date.now()&&<small className="amber">Paused until {time(r.cooldownUntil!)} after failed connections</small>}</div></div><div className="row-actions">{data.settings.routeId===r.id?<><span className="in-use"><Check size={14}/>In use</span>{r.id==='proxy-pool'&&<Button disabled={!!pending} title="Go back to your previous route; the pool is then used only when that route's exit is used up" onClick={()=>act('role','/admin/pool/role',{select:false},'Pool is now standby only')}>Make standby only</Button>}</>:<Button disabled={!!pending} onClick={()=>act('route','/admin/settings',{routeId:r.id},'Gateway route updated')}>Use this exit</Button>}{(r.cooldownUntil||0)>Date.now()&&<Button disabled={!!pending} title={'Paused after failed connections until '+time(r.cooldownUntil!)+'. Try it again now.'} onClick={()=>act('resume:'+r.id,'/admin/routes/resume',{id:r.id},'Route resumed')}><Play size={14}/>Resume now</Button>}<Button disabled={!!pending} onClick={()=>setTesting(r)}><FlaskConical size={14}/>Test</Button>{!relayOnly&&settingsPage(r)&&<Button title={'Open the '+settingsPage(r)+' page'} onClick={()=>go(settingsPage(r)!)}><Cog size={14}/>Settings</Button>}{platformOf(r)&&<Button disabled={!!pending} title="Deploy the current relay code to this relay again; its address and access token stay the same" onClick={()=>setManaging({route:r,mode:'update'})}>Update</Button>}<Button disabled={!!pending} title={r.id==='direct'?(r.enabled?'Never send requests from your own network address. Needs another route to be on.':'Allow requests to use your own network address again'):undefined} onClick={()=>act('toggle:'+r.id,'/admin/routes/toggle',{id:r.id,enabled:!r.enabled},r.enabled?(r.id==='direct'?'Direct is off: requests will not use your own address':'Route disabled'):'Route enabled')}>{r.enabled?'Disable':'Enable'}</Button>{!['direct','warp','psiphon','surfshark','tor','lantern','urnetwork','mullvad','windscribe'].includes(r.id)&&<button className="icon-button danger" aria-label={'Delete route '+r.name} onClick={()=>removeRoute(r)}><Trash2 size={15}/></button>}</div>{out&&<Stamp until={r.exhaustedUntil!} refused={r.status?.startsWith('Refused')}/>}</div>;}):<div className="section-block"><Empty icon={Radio} title="Connect your first relay">Add the endpoint of a deployed relay. Polygate preserves the target URL, path, body, status, and streaming response.</Empty></div>}</section>
    {!relayOnly&&<details className="route-advanced"><summary>Advanced routing policy</summary><section className="section-block form-section policy-section"><h2>Routing policy</h2><p className="subtle">How requests choose an exit, and what happens when one is used up or cannot connect. The map view shows the same settings.</p><ExitPolicy data={data} act={act} go={go}/></section></details>}
    {addForm}
    <div className="note"><Shield size={17}/><p>{relayOnly?'Relay endpoints see your request content and upstream credentials. Use endpoints you control. Polygate deploys the bundled templates for you with a platform token that it uses for the deploy and keeps only if you ask it to remember it; each relay gets its own generated access token. A relay is the TLS client OpenCode Free sees, and OpenCode Free accepts only Bun’s TLS cipher list: Bun (Vercel), or Node with that list (Vercel Node, Netlify).':'Requests use the selected route. A disabled or unavailable route returns an error; Polygate does not silently send traffic directly. SOCKS traffic is bridged through Polygate’s built-in SOCKS bridge.'}</p></div>
    {relayOnly&&<section className="section-block form-section"><h2>Relay wire contract</h2><pre className="code-block">{`POST https://your-relay/\nx-relay-target: https://opencode.ai\nx-relay-path: /inference/v1/chat/completions\nx-relay-key: <optional access token>\n\nOriginal inference headers and JSON body`}</pre><p className="muted">The Vercel template (streaming, Bun or Node) and the buffered Netlify template (Node) carry OpenCode Free and other providers. Cloudflare Workers and Deno Deploy cannot set the TLS cipher list OpenCode Free checks, so they are offered for Z.ai, Kilo, and custom providers and skipped for OpenCode Free automatically. Test any deployed relay from this app: the Test button sends a real chat request.</p></section>}
  </>;
}

function RequestPage({data,act,go,retry,failed}:{failed:boolean;go:(page:Page)=>void;retry:(model:string)=>void;data:Snapshot;act:Function}){const {confirm,dialog}=useConfirm();const [selected,setSelected]=useState('');const [query,setQuery]=useState('');const [filter,setFilter]=useState(()=>failed?'errors':recall('request-filter')||'all');
  useEffect(()=>{if(failed)setFilter('errors');},[failed]);
  const target=(provider:string,model:string)=>{const p=data.settings.providers.find(p=>p.id===provider||p.name===provider||p.id===model.split('/')[0]);return poolNames.find(name=>name.replace('.','').toLowerCase()===p?.kind);};
  const rows=data.logs.filter(l=>(l.model+' '+l.route+' '+l.protocol+' '+l.error).toLowerCase().includes(query.toLowerCase())&&(filter==='all'||(filter==='errors'?l.status>=400:l.status<400)));return <>{dialog}<section className="section-block"><div className="section-toolbar"><div className="search"><Search size={16}/><input aria-label="Search activity" placeholder="Filter model, protocol, route, error…" value={query} onChange={e=>setQuery(e.target.value)}/></div><Select aria-label="Request result" value={filter} onChange={v=>{setFilter(v);remember('request-filter',v);}}><option value="all">All requests</option><option value="success">Successful</option><option value="errors">Failed</option></Select><span className="toolbar-spacer"/><Button onClick={async()=>{if(await confirm('Clear all recorded activity? The request list and its details are removed.',{title:'Clear activity',confirm:'Clear activity'}))act('logs','/admin/logs/clear',{},'Activity cleared');}}><Trash2 size={14}/>Clear activity</Button></div><Logs rows={rows} selected={selected} onSelect={r=>setSelected(selected===r.id?'':r.id)}/><p className="subtle table-hint">Select a row to see the request shape recorded with it: sizes, counts, header names and the upstream answer. Prompts, completions and credentials are never recorded.</p></section>{selected&&<RequestDetail id={selected} onClose={()=>setSelected('')}/>}{rows.filter(l=>l.error).length>0&&<section className="section-block form-section"><h2>Recent errors</h2>{rows.filter(l=>l.error).slice(0,8).map(l=><div className="error-row" key={l.id}><Badge state={statusState(l.status)}>{l.status}</Badge><div><strong>{l.model}</strong><p>{l.error}</p><div className="retry-tools">
      {target(l.provider,l.model)&&<button className="text-button" onClick={()=>{const name=target(l.provider,l.model)!;remember(name.replace('.','').toLowerCase()+'-tab','Accounts');go(name);}}>Open {target(l.provider,l.model)} accounts</button>}
      {!/route|exit|proxy|relay|timeout/i.test(l.error)&&<button className="text-button" onClick={()=>go('Routing')}>View routing</button>}
      {l.status===429?<button className="text-button" onClick={()=>go('Usage')}>Check usage and limits</button>:
        l.status===401||l.status===403?<button className="text-button" onClick={()=>go('Settings')}>Check API keys</button>:
        /route|exit|proxy|relay|timeout/i.test(l.error)?<button className="text-button" onClick={()=>go('Routing')}>Check routing</button>:
        <button className="text-button" onClick={()=>go('Providers')}>Check providers</button>}
      <button className="text-button" title="Enter a new message. Request logs contain no prompts." onClick={()=>retry(l.model||'auto')}>Retry in Playground</button>
    </div></div><span className="mono subtle">{time(l.time)}</span></div>)}</section>}</>;}

function Preferences({data,act,copy,pending,notice,refresh,onSignedOut}:{data:Snapshot;act:Function;copy:(s:string)=>void;pending:string;notice:Notice;refresh:()=>void;onSignedOut:()=>void}){
  const [form,setForm]=useState({maxConcurrent:String(data.settings.maxConcurrent),maxQueue:String(data.settings.maxQueue),timeoutSec:String(data.settings.timeoutMs/1000),retries:String(data.settings.retries),refreshMinutes:String(data.settings.refreshMinutes),queueWaitSec:String((data.settings.queueWaitMs||0)/1000)});
  // Unsaved edits are shown next to the Save button, so it is clear whether what is on screen is what is applied.
  const dirty=form.maxConcurrent!==String(data.settings.maxConcurrent)||form.maxQueue!==String(data.settings.maxQueue)||form.timeoutSec!==String(data.settings.timeoutMs/1000)||form.retries!==String(data.settings.retries)||form.refreshMinutes!==String(data.settings.refreshMinutes)||form.queueWaitSec!==String((data.settings.queueWaitMs||0)/1000);
  return <><details open data-set="Limits"><summary>Limits</summary><section className="section-block form-section"><h2>Gateway limits <ApplyTag when="save"/></h2><p className="muted">Queue waiting, retries, and inference share the same request deadline.</p><form onSubmit={e=>{e.preventDefault();const n=(v:string,f:number)=>{const t=v.trim();if(!t)return f;const x=Number(t);return Number.isFinite(x)?x:f;};const next={maxConcurrent:Math.trunc(n(form.maxConcurrent,data.settings.maxConcurrent)),maxQueue:Math.trunc(n(form.maxQueue,data.settings.maxQueue)),timeoutMs:Math.round(n(form.timeoutSec,data.settings.timeoutMs/1000)*1000),retries:Math.trunc(n(form.retries,data.settings.retries)),refreshMinutes:Math.trunc(n(form.refreshMinutes,data.settings.refreshMinutes)),queueWaitMs:Math.round(n(form.queueWaitSec,(data.settings.queueWaitMs||0)/1000)*1000)};void act('settings','/admin/settings',next,'Gateway settings saved').then((ok:boolean)=>{if(ok)setForm({maxConcurrent:String(next.maxConcurrent),maxQueue:String(next.maxQueue),timeoutSec:String(next.timeoutMs/1000),retries:String(next.retries),refreshMinutes:String(next.refreshMinutes),queueWaitSec:String(next.queueWaitMs/1000)});});}}><div className="form-grid three"><Field label="Concurrent requests" hint="0 = no limit"><input type="number" required min="0" max="64" value={form.maxConcurrent} onChange={e=>setForm({...form,maxConcurrent:e.target.value})}/></Field><Field label="Queue capacity"><input type="number" required min="0" max="512" value={form.maxQueue} onChange={e=>setForm({...form,maxQueue:e.target.value})}/></Field><Field label="Deadline (seconds)"><input type="number" required min="1" max="600" value={form.timeoutSec} onChange={e=>setForm({...form,timeoutSec:e.target.value})}/></Field><Field label="Transient retries"><input type="number" required min="0" max="2" value={form.retries} onChange={e=>setForm({...form,retries:e.target.value})}/></Field><Field label="Catalog refresh (minutes)"><input type="number" required min="5" max="1440" value={form.refreshMinutes} onChange={e=>setForm({...form,refreshMinutes:e.target.value})}/></Field><Field label="Queue wait (seconds)" hint="0 waits until the deadline. A shorter wait answers 429 so clients can retry."><input type="number" required min="0" max="120" value={form.queueWaitSec} onChange={e=>setForm({...form,queueWaitSec:e.target.value})}/></Field></div><div className="form-actions">{dirty&&<span className="apply-tag dirty" role="status">Unsaved changes</span>}<Button type="submit" variant="primary" disabled={!!pending}>Save settings</Button></div></form></section></details><details open data-set="Client keys"><summary>Client keys</summary><KeysPanel data={data} copy={copy} notice={notice} refresh={refresh}/></details><details open data-set="Identity"><summary>Identity</summary><section className="section-block form-section"><h2>Adaptive provider <ApplyTag when="now"/></h2><div className="inline-form"><p className="muted">Refresh the OpenCode source-derived identity recipe. Requests use the last valid cached recipe when sources are unreachable.</p><Button disabled={!!pending} onClick={()=>act('identity','/admin/identity/refresh',{},'Identity refresh completed')}><RefreshCw size={15} className={pending==='identity'?'spin':''}/>Refresh identity</Button></div></section></details>{data.server.mode==='server'&&<details open data-set="Security"><summary>Security</summary><SecurityPanel serverMode={data.server?.mode==='server'} notice={notice} onSignedOut={onSignedOut}/></details>}{data.server.mode==='server'&&<details open data-set="HTTPS"><summary>HTTPS</summary><HttpsPanel serverMode={data.server?.mode==='server'} notice={notice}/></details>}<details open data-set="Alerts"><summary>Alerts</summary><NotifySettings data={data} notice={notice} refresh={refresh}/></details></>;
}
