import {createContext,useContext,useEffect,useId,useRef,useState,type ReactNode} from 'react';
import {Check,ChevronDown,Menu,Power,Workflow} from 'lucide-react';

export const poolNames=['Z.ai','DeepAI','QwenWork','WorkBuddy','Freebuff'] as const;
type Pool=typeof poolNames[number];
type Nav={page:string;switchTo:(p:Pool)=>void;route:()=>void;counts:number[];totals:(number|undefined)[];active:boolean[];enabled:boolean;busy:boolean;toggle:()=>void};
export const PoolNavigation=createContext<Nav|null>(null);
export function PoolSidebar({children}:{children:ReactNode}){
  const [open,setOpen]=useState(false);
  const ref=useRef<HTMLElement>(null);
  const button=useRef<HTMLButtonElement>(null);
  useEffect(()=>{
    if(!open)return;
    const close=(e:KeyboardEvent)=>{if(e.key==='Escape'){setOpen(false);button.current?.focus();}};
    const main=ref.current?.parentElement?.querySelector('main');
    if(main)main.inert=true;
    ref.current?.querySelector<HTMLButtonElement>('.pool-switch')?.focus();
    const narrow=window.matchMedia('(max-width:850px)');
    const resize=()=>{if(!narrow.matches)setOpen(false);};
    narrow.addEventListener('change',resize);
    window.addEventListener('keydown',close);
    return ()=>{narrow.removeEventListener('change',resize);window.removeEventListener('keydown',close);if(main)main.inert=false;};
  },[open]);
  return <>
    <button className="pool-menu" ref={button} aria-expanded={open} onClick={()=>setOpen(!open)}><Menu size={17}/> Provider menu</button>
    {open&&<div className="pool-shade" onClick={()=>setOpen(false)}/>}
    <aside ref={ref} className={'sidebar zai-sidebar'+(open?' pool-open':'')} onClick={e=>{if((e.target as Element).closest('button:not(.pool-switch)'))setOpen(false);}}>{children}</aside>
  </>;
}
export function PoolSwitch({children}:{children:ReactNode}){
  const nav=useContext(PoolNavigation);
  const [open,setOpen]=useState(false);
  const trigger=useRef<HTMLButtonElement>(null);
  const root=useRef<HTMLDivElement>(null);
  const id=useId();
  useEffect(()=>{
    if(!open)return;
    const outside=(e:PointerEvent)=>{if(!root.current?.contains(e.target as Node))setOpen(false);};
    document.addEventListener('pointerdown',outside);
    return ()=>document.removeEventListener('pointerdown',outside);
  },[open]);
  if(!nav)return null;
  return <div ref={root} className="pool-picker"
    onBlur={e=>{if(!e.currentTarget.contains(e.relatedTarget))setOpen(false);}}
    onKeyDown={e=>{
      if(!open)return;
      if(e.key==='Escape'){
        e.stopPropagation();
        setOpen(false);
        trigger.current?.focus();
      }else if(e.key==='ArrowDown'||e.key==='ArrowUp'){
        e.preventDefault();
        const rows=Array.from(e.currentTarget.querySelectorAll<HTMLButtonElement>('.pool-picker-option'));
        const i=rows.indexOf(document.activeElement as HTMLButtonElement);
        rows[(i<0?(e.key==='ArrowDown'?0:rows.length-1):i+(e.key==='ArrowDown'?1:-1)+rows.length)%rows.length]?.focus();
      }
    }}>
    <button type="button" ref={trigger} className="brand zai-brand pool-switch" aria-label="Switch provider"
      aria-expanded={open} aria-controls={open?id:undefined} onClick={()=>setOpen(!open)}>
      {children}<ChevronDown size={16}/>
    </button>
    {open&&<div id={id} className="pool-picker-options" role="group" aria-label="Provider workspaces">
      <div className="pool-caption"><span>Provider</span><span>Ready</span></div>
      {poolNames.map((name,i)=>{
        const ready=nav.counts[i],total=nav.totals[i],current=nav.page===name;
        const state=!nav.active[i]?'off':total==null?'unknown':ready?'ready':'empty';
        const detail=state==='off'?'Disabled':state==='unknown'?'Checking accounts':ready+' of '+total+' ready';
        return <button type="button" key={name} className="pool-picker-option" aria-current={current?'page':undefined}
          aria-label={name+', '+detail} title={detail} onClick={()=>{
            setOpen(false);
            if(!current)nav.switchTo(name);
            else trigger.current?.focus();
          }}>
          <i data-state={state}/><span>{name}</span>{current&&<Check size={14}/>}
          <small>{state==='off'?'Off':state==='unknown'?'—':ready+'/'+total}</small>
        </button>;
      })}
    </div>}
  </div>;
}
export function PoolActions(){
  const nav=useContext(PoolNavigation);
  return nav&&<>
    {nav.page==='DeepAI'&&<button className="nav-item" onClick={nav.route}><Workflow size={18}/><span>Routing</span></button>}
    <button type="button" className="nav-item" disabled={nav.busy} onClick={nav.toggle}><Power size={17}/><span>{nav.enabled?'Disable':'Enable'} provider</span></button>
  </>;
}
