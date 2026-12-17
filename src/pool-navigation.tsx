import {createContext,useContext,useEffect,useRef,useState,type ReactNode} from 'react';
import {ChevronDown,Menu,Power,Workflow} from 'lucide-react';

export const poolNames=['Z.ai','DeepAI','QwenWork','WorkBuddy','Freebuff'] as const;
type Pool=typeof poolNames[number];
type Nav={page:string;switchTo:(p:Pool)=>void;route:()=>void;counts:number[];enabled:boolean;busy:boolean;toggle:()=>void};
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
    ref.current?.querySelector('select')?.focus();
    const narrow=window.matchMedia('(max-width:850px)');
    const resize=()=>{if(!narrow.matches)setOpen(false);};
    narrow.addEventListener('change',resize);
    window.addEventListener('keydown',close);
    return ()=>{narrow.removeEventListener('change',resize);window.removeEventListener('keydown',close);if(main)main.inert=false;};
  },[open]);
  return <>
    <button className="pool-menu" ref={button} aria-expanded={open} onClick={()=>setOpen(!open)}><Menu size={17}/> Provider menu</button>
    {open&&<div className="pool-shade" onClick={()=>setOpen(false)}/>}
    <aside ref={ref} className={'sidebar zai-sidebar'+(open?' pool-open':'')} onClick={e=>{if((e.target as Element).closest('button'))setOpen(false);}}>{children}</aside>
  </>;
}
export function PoolSwitch(){
  const nav=useContext(PoolNavigation);
  return nav&&<label className="pool-switch"><ChevronDown size={16}/>
    <select aria-label="Switch provider" value={nav.page} onChange={e=>nav.switchTo(e.target.value as Pool)}>
      {poolNames.map((name,i)=><option value={name} key={name}>{name} · {nav.counts[i]} ready</option>)}
    </select>
  </label>;
}
export function PoolActions(){
  const nav=useContext(PoolNavigation);
  return nav&&<>
    {nav.page==='DeepAI'&&<button className="nav-item" onClick={nav.route}><Workflow size={18}/><span>Routing</span></button>}
    <button type="button" className="nav-item" disabled={nav.busy} onClick={nav.toggle}><Power size={17}/><span>{nav.enabled?'Disable':'Enable'} provider</span></button>
  </>;
}
