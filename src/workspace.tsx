import {useEffect, useRef, useState} from 'react';
import {ArrowRight, Check, Search, Keyboard} from 'lucide-react';
import {Dialog} from './mcp';
import {Button, type Snapshot} from './ui';

export function recall(key:string) {
  try { return localStorage.getItem('polygate-'+key) || ''; } catch { return ''; }
}
export function remember(key:string,value:string) {
  try { localStorage.setItem('polygate-'+key,value); } catch { /* Private session */ }
}
export function useWorkspaceTab<T extends string>(key:string, initial:T, tabs:{name:T}[]) {
  const [tab,setTab]=useState<T>(()=>tabs.find(t=>t.name===recall(key))?.name || initial);
  useEffect(()=>{remember(key,tab);window.scrollTo(0,0);},[key,tab]);
  return [tab,setTab] as const;
}

export const sections:Record<string,string>={
  Updates:'version release install', Appearance:'theme color font size dark mode layout density compact dense',
  'Desktop app':'close tray window', Limits:'concurrency queue timeout requests',
  'Client keys':'API password tokens budget expiry', Identity:'adaptive provider',
  Security:'dashboard password sign in', HTTPS:'domain certificate TLS',
  Alerts:'webhook notifications', Backup:'export import restore settings'
};

export function CommandMenu({commands,close}:{commands:{label:string,keywords?:string,run:()=>void}[],close:()=>void}) {
  const [query,setQuery]=useState('');
  const [index,setIndex]=useState(0);
  const items=commands.filter(c=>query.trim().toLowerCase().split(/\s+/).every(word=>
    (c.label+' '+(c.keywords||'')).toLowerCase().includes(word)));
  const active=Math.min(index,items.length-1);
  const pick=(i:number)=>{if(items[i]){close();items[i].run();}};
  useEffect(()=>{document.getElementById('command-'+active)?.scrollIntoView({block:'nearest'});},[active]);
  return <Dialog title="Quick search" icon={<Search size={18}/>} onClose={close}>
    <input className="command-input" data-autofocus role="combobox" aria-expanded="true" aria-controls="commands"
      aria-activedescendant={active>=0?'command-'+active:undefined} aria-label="Search pages, settings and actions"
      placeholder="Search pages, settings and actions…" value={query} onChange={e=>{setQuery(e.target.value);setIndex(0);}}
      onKeyDown={e=>{
        if(e.nativeEvent.isComposing||!items.length)return;
        if(e.key==='Enter'){e.preventDefault();pick(active);}
        if(e.key==='ArrowDown'||e.key==='ArrowUp'){
          e.preventDefault();setIndex((active+(e.key==='ArrowDown'?1:-1)+items.length)%items.length);
        }
      }}/>
    <div id="commands" role="listbox" aria-label="Results" className="command-list">
      {items.map((c,i)=><button type="button" key={c.label} tabIndex={-1} role="option" aria-selected={active===i}
        id={'command-'+i} onClick={()=>pick(i)}>{c.label}<ArrowRight size={15}/></button>)}
    </div>
    {!items.length&&<p role="status">No matches. Try “keys” or “models”.</p>}
  </Dialog>;
}

export function ShortcutHelp({desktop,close}:{desktop:boolean;close:()=>void}){
  const shortcuts=[
    ['Quick search','Ctrl + K'],['Keyboard shortcuts','Ctrl + /'],['Close dialog','Esc'],
    ['Send a Playground message','Ctrl + Enter'],['Move between tabs','← / →'],
    ...(desktop?[['Switch compact view','Ctrl + Shift + M'],['Pause or resume in compact view','Ctrl + P']]:[])
  ];
  return <Dialog title="Keyboard shortcuts" icon={<Keyboard size={18}/>} onClose={close}>
    <dl className="shortcut-list">{shortcuts.map(([name,keys])=><div key={name}><dt>{name}</dt><dd><kbd>{keys}</kbd></dd></div>)}</dl>
  </Dialog>;
}

export function SettingsSearch({target}:{target:string}) {
  const [query,setQuery]=useState('');
  const input=useRef<HTMLInputElement>(null);
  const [count,setCount]=useState(0);
  useEffect(()=>{
    const all=[...document.querySelectorAll<HTMLDetailsElement>('details[data-set]')];
    const search=query.trim().toLowerCase();
    let matches=0;
    for(const el of all){
      const name=el.dataset.set!;
      const visible=(name+' '+sections[name]+' '+el.textContent).toLowerCase().includes(search);
      el.hidden=!visible;
      if(visible){matches++;if(search)el.open=true;}
    }
    setCount(matches);
  },[query]);
  useEffect(()=>{
    if(!target)return;
    setQuery('');
    const frame=requestAnimationFrame(()=>{
      const found=[...document.querySelectorAll<HTMLDetailsElement>('details[data-set]')].find(el=>el.dataset.set===target);
      if(found){found.open=true;found.querySelector('summary')?.focus();found.scrollIntoView({block:'start'});}
    });
    return ()=>cancelAnimationFrame(frame);
  },[target]);
  return <div className="settings-search">
    <input ref={input} type="search" aria-label="Search settings" placeholder="Search settings…" value={query} onChange={e=>setQuery(e.target.value)}/>
    <Button onClick={()=>document.querySelectorAll<HTMLDetailsElement>('details[data-set]:not([hidden])').forEach(el=>el.open=false)}>Collapse all</Button>
    <Button onClick={()=>document.querySelectorAll<HTMLDetailsElement>('details[data-set]:not([hidden])').forEach(el=>el.open=true)}>Expand all</Button>
    {query&&!count&&<span role="status">No matching settings</span>}
  </div>;
}
