import { versionLabel } from './version-label';
import {useEffect, useRef, useState} from 'react';
import {Activity, ArrowUpRight, BarChart3, Box, ChevronDown, ChevronRight, Cloud, FileText,
  Github, Globe, Hammer, Layers3, ListOrdered, LogOut, PanelLeftClose, PanelLeftOpen, Plug,
  Radio, ScrollText, Search, Server, Settings2, ShieldCheck, Stethoscope, Terminal, Waypoints,
  Flame, Lock, Network, Shield, Wind, Workflow, type LucideIcon} from 'lucide-react';
import {Logo, NexaLogo, gatewayState, type Snapshot} from './ui';
import {NEXAMODEL_URL} from './provider-edit';
import {recall, remember} from './workspace';
import type {Page} from './App';
import './sidebar.css';

type Item = [Page, LucideIcon];
const routingPages: Item[] = [
  ['Proxies', Globe], ['Relays', Radio], ['WARP', Cloud], ['Psiphon', Waypoints], ['Surfshark', ShieldCheck], ['Tor', Lock], ['Lantern', Flame], ['URnetwork', Network], ['Mullvad', Shield], ['Windscribe', Wind]
];
export const inRouting = (page:Page) => page==='Routing'||routingPages.some(([name])=>name===page);
const groups: {label:string; items:Item[]}[] = [
  {label:'Workspace', items:[['Overview',Layers3],['Agent',Hammer],['Models',Box],['Chains',ListOrdered],['Providers',Server],['Playground',Terminal]]},
  {label:'Network', items:[['Routing',Workflow],['MCP',Plug]]},
  {label:'Monitoring', items:[['Requests',Activity],['Usage',BarChart3],['Logs',ScrollText],['Doctor',Stethoscope]]}
];
const smallScreen = '(max-width: 850px)';

type Props = {
  page: Page;
  data: Snapshot|null;
  go: (p:Page)=>void;
  search: ()=>void;
  signOut: ()=>void;
};

export function Sidebar({page,data,go,search,signOut}:Props) {
  const [compact,setCompact]=useState(()=>recall('sidebar')==='compact');
  const [narrow,setNarrow]=useState(()=>window.matchMedia(smallScreen).matches);
  const [drawer,setDrawer]=useState(false);
  const [folded,setFolded]=useState(()=>new Set(recall('sidebar-folded').split(',').filter(Boolean)));
  const [routing,setRouting]=useState(()=>inRouting(page));
  const rail=useRef<HTMLElement>(null);
  const toggle=useRef<HTMLButtonElement>(null);
  const iconOnly=narrow?!drawer:compact;
  const status=gatewayState(data??undefined);
  const server=data?.server.mode==='server';

  useEffect(()=>{
    const mq=window.matchMedia(smallScreen);
    const resize=()=>{setNarrow(mq.matches);setDrawer(false);};
    mq.addEventListener('change',resize);
    return ()=>mq.removeEventListener('change',resize);
  },[]);
  useEffect(()=>{
    if(!drawer)return;
    const main=rail.current?.parentElement?.querySelector('main');
    if(main)main.inert=true;
    const dismiss=(e:KeyboardEvent)=>{
      if(e.key==='Escape'){setDrawer(false);toggle.current?.focus();}
      if((e.ctrlKey||e.metaKey)&&e.key.toLowerCase()==='k')setDrawer(false);
    };
    window.addEventListener('keydown',dismiss);
    return ()=>{if(main)main.inert=false;window.removeEventListener('keydown',dismiss);};
  },[drawer]);

  useEffect(()=>{
    const section=groups.find(g=>g.items.some(([name])=>name===page||(name==='Routing'&&inRouting(page))));
    if(section)setFolded(prev=>{
      if(!prev.has(section.label))return prev;
      const next=new Set(prev);
      next.delete(section.label);
      return next;
    });
    if(inRouting(page))setRouting(true);
  },[page]);
  useEffect(()=>{remember('sidebar-folded',[...folded].join(','));},[folded]);
  useEffect(()=>{
    const current=rail.current?.querySelector('nav [aria-current="page"]');
    current?.scrollIntoView({block:'nearest'});
  },[page,iconOnly,routing,folded]);

  function switchWidth(){
    if(narrow){setDrawer(!drawer);return;}
    remember('sidebar',compact?'expanded':'compact');
    setCompact(!compact);
  }
  function fold(label:string){
    const next=new Set(folded);
    if(next.has(label))next.delete(label);else next.add(label);
    setFolded(next);
  }
  function visit(target:Page){
    if(target==='Routing'){
      setRouting(page!=='Routing'||!routing);
      if(page==='Routing')return;
    }
    setDrawer(false);
    go(target);
    if(drawer)requestAnimationFrame(()=>document.getElementById('page-title')?.focus({preventScroll:true}));
  }
  function link([name,Icon]:Item){
    const parent=name==='Routing';
    const current=page===name||((page==='WorkBuddy'||page==='QwenWork'||page==='Freebuff')&&name==='Providers');
    return <div key={name}>
      <button type="button" className="rail-link" aria-label={name} title={name==='Guide'?'Guide & architecture':name}
        aria-current={current?'page':undefined} aria-expanded={parent?routing:undefined}
        aria-controls={parent?'routing-sub':undefined} onClick={()=>visit(name)}>
        <Icon size={17} aria-hidden="true"/><span>{name}</span>
        {parent&&<ChevronRight className="rail-arrow" size={14} aria-hidden="true"/>}
      </button>
      {parent&&<div id="routing-sub" className="rail-sub" role="group" aria-label="Routing options" hidden={!routing}>
        {routingPages.map(link)}
      </div>}
    </div>;
  }
  const action=iconOnly?'Expand sidebar':'Collapse sidebar';
  const state=status.state==='ready'?'Ready':status.label;
  return <>
    {drawer&&<div className="rail-shade" aria-hidden="true" onClick={()=>{setDrawer(false);toggle.current?.focus();}}/>}
    <aside ref={rail} className={'sidebar gateway-rail'+(iconOnly?' icons':'')+(drawer?' drawer':'')} aria-label="Polygate">
      <div className="rail-top">
        <button type="button" className="rail-brand" onClick={()=>visit('Overview')} aria-label="Polygate overview">
          <Logo size={25}/>Polygate
        </button>
        <button ref={toggle} type="button" className="rail-toggle" title={action} aria-label={action}
          aria-expanded={!iconOnly} onClick={switchWidth}>
          {iconOnly?<PanelLeftOpen size={18}/>:<PanelLeftClose size={18}/>}
        </button>
      </div>
      <a className="rail-sponsor" href={NEXAMODEL_URL} target="_blank" rel="noopener noreferrer"
        title="Sponsored by NexaModel" aria-label="Sponsored by NexaModel">
        <NexaLogo size={26} tone="rail"/>
        <span><small>Sponsored by</small><strong>NexaModel</strong></span>
        <ArrowUpRight size={16}/>
      </a>
      <button type="button" className="rail-link rail-search" aria-label="Quick search" aria-keyshortcuts="Control+k Meta+k"
        title="Quick search (Ctrl+K)" onClick={()=>{setDrawer(false);search();}}>
        <Search size={16}/><span>Search</span><kbd>Ctrl K</kbd>
      </button>
      <nav aria-label="Workspace">
        {groups.map(({label,items})=>{
          const open=iconOnly||!folded.has(label);
          return <div key={label} className="rail-group">
            <button type="button" className="rail-heading" aria-expanded={open} aria-controls={'rail-'+label} onClick={()=>fold(label)}>
              {label}<ChevronDown size={13} aria-hidden="true"/>
            </button>
            <div id={'rail-'+label} hidden={!open}>
              {items.filter(([name])=>name!=='Agent'||data?.server.mode==='desktop').map(link)}
            </div>
          </div>;
        })}
      </nav>
      <div className="sidebar-bottom">
        {link(['Guide',FileText])}
        {link(['Settings',Settings2])}
        {server&&<button type="button" className="rail-link" aria-label="Sign out" title="Sign out" onClick={()=>{setDrawer(false);signOut();}}>
          <LogOut size={17}/><span>Sign out</span>
        </button>}
        <div className="rail-status" title={status.sentence+' · '+location.hostname+(data?.version?' · '+versionLabel(data.version):'')}>
          <span className={'status-dot '+status.dot} role="img" aria-label={status.sentence}/>
          <span>{state}</span><small>{data?.version&&versionLabel(data.version)}</small>
          <a href="https://github.com/B3hnamR/Polygate" target="_blank" rel="noopener noreferrer" aria-label="Polygate on GitHub" title="Polygate on GitHub"><Github size={14}/></a>
        </div>
      </div>
    </aside>
  </>;
}
