import {useState,useEffect,useLayoutEffect,useCallback,useRef,useId,Children,Fragment,isValidElement,type CSSProperties,type ReactNode,type KeyboardEvent,type ButtonHTMLAttributes} from 'react';
import {createPortal} from 'react-dom';
import {Activity,Box,Check,ChevronDown} from 'lucide-react';
import {api} from './api';
import type {LogRow,Model,Settings} from '../shared/contracts/types';
export type CheckItem={id:string;severity:'blocking'|'warning';title:string;detail:string;page:string;fix?:{label:string;endpoint:string;body?:Record<string,unknown>}};
export type Snapshot={settings:Settings;surfsharkEnabled?:boolean;inboxWarnings?:string[];poolCounts?:{qwenwork:number;workbuddy:number;qwenTotal?:number;workbuddyTotal?:number};models:Model[];logs:LogRow[];stats:any;queue:{active:number;waiting:number};identity:any;proxy:any;ready:{ready:boolean;state:'paused'|'starting'|'ready'|'attention';issues:{code:string;message:string;page:string}[];checklist:CheckItem[];acknowledged?:number;models:number;routes:number};notices:number;server:{platform:string;mode:string};version:string;runtime:string;routeInfo:Record<string,{role:'active'|'backup'|'off';label:string;tone:string;detail:string}>;backup:{id:string;name:string;usable:boolean;why:string}[];spread?:string[];checks?:Record<string,{providerId:string;total:number;done:number;ok:number;failed:number;running:boolean;startedAt:number;finishedAt?:number;note?:string}>};
// The Polygate mark (assets/logo.svg): a hexagon with a lit gate archway. Gradient ids are unique per instance so several can share a page.
// The same Night sea mark as the app icon and favicon (assets/logo.svg); another theme draws it in its own colours (--logo-* in tokens.css).
export function Logo({size=36}:{size?:number}){
  return <svg width={size} height={size} viewBox="0 0 256 256" role="img" aria-label="Polygate">
    <polygon points="128.0,33.1 210.2,80.5 210.2,175.5 128.0,222.9 45.8,175.5 45.8,80.5" style={{fill:'var(--logo,#5c8374)',stroke:'var(--logo,#5c8374)'}} strokeWidth="40" strokeLinejoin="round"/><path d="M86 190V124A42 42 0 0 1 170 124V190Z" style={{fill:'var(--logo-gate,#040d12)'}}/><path d="M99 190V124A29 29 0 0 1 157 124V190Z" style={{fill:'var(--logo-light,#93b1a6)'}}/></svg>;
}
export function NexaLogo({size=20,tone='page'}:{size?:number;tone?:'rail'|'page'}){
  const base=tone==='rail'?'var(--rail-ink2)':'var(--accent-dim)';
  const facetTop=tone==='rail'?'var(--rail-ink)':'var(--accent)';
  const facetEdge=tone==='rail'?'color-mix(in srgb,var(--rail-ink) 74%,var(--rail))':'var(--accent-2)';
  const cutout=tone==='rail'?'var(--rail)':'var(--on-accent)';
  return <svg width={size} height={size} viewBox="0 0 256 256" role="img" aria-label="NexaModel" style={{flexShrink:0}}>
    <polygon points="128,18 223,73 223,183 128,238 33,183 33,73" style={{fill:base}}/>
    <polygon points="128,18 223,73 223,183 128,128" style={{fill:facetTop}}/>
    <polygon points="128,128 223,183 128,238 82,211" style={{fill:facetEdge}}/>
    <path d="M78 184V74H106L150 140V74H178V184H150L106 118V184Z" style={{fill:cutout}}/>
  </svg>;
}
export const ms=(n:number)=>n?`${Math.round(n).toLocaleString()} ms`:'-';
export const time=(n:number)=>new Date(n).toLocaleTimeString([],{hour:'2-digit',minute:'2-digit',second:'2-digit'});
export const statusState=(n:number)=>n<400?'available':n===429||n===499?'cooldown':'error';
export function Button({children,variant='',disabled=false,className='',title='',type='button',...props}:ButtonHTMLAttributes<HTMLButtonElement>&{variant?:string}){return <button {...props} type={type} title={title} disabled={disabled} className={`button ${variant} ${className}`}>{children}</button>;}
// Says when a setting takes effect, so nobody has to guess whether a change needs Save or a restart.
export function ApplyTag({when}:{when:'now'|'save'|'restart'}){const text={now:'Applies immediately',save:'Applies when saved',restart:'Needs a restart'}[when];return <span className={`apply-tag ${when}`}>{text}</span>;}
// A sticky row of links to the sections that are on the page (sections that rendered nothing are left out).
export function SectionNav({label}:{label:string}){
  const [items,setItems]=useState<string[]>([]);
  useEffect(()=>{const read=()=>setItems([...document.querySelectorAll<HTMLElement>('[data-set]')].filter(e=>e.childElementCount>0).map(e=>e.dataset.set!));read();const t=setTimeout(read,800);return()=>clearTimeout(t);},[]);
  if(items.length<2)return null;
  return <nav className="settings-nav" aria-label={label}>{items.map(n=><button key={n} type="button" className="filter-chip" onClick={()=>{
    const el=document.querySelector<HTMLDetailsElement>('[data-set="'+n+'"]');
    if(el){el.open=true;el.querySelector('summary')?.focus();el.scrollIntoView({block:'start'});}
  }}>{n}</button>)}</nav>;
}
// One word for what the gateway can do right now. "Online" used to mean only that the switch was on.
export function gatewayState(d?:{settings:{enabled:boolean};ready?:Snapshot['ready']}){
  const s=d?(d.ready?.state||(d.settings.enabled?'ready':'paused')):undefined;
  if(!s)return {state:'connecting' as const,label:'Connecting',badge:'neutral',dot:'',sentence:'Connecting to gateway'};
  if(s==='ready')return {state:s,label:'Ready',badge:'running',dot:'online',sentence:'Gateway is ready'};
  if(s==='paused')return {state:s,label:'Paused',badge:'neutral',dot:'',sentence:'Gateway paused'};
  if(s==='starting')return {state:s,label:'Starting',badge:'cooldown',dot:'attention',sentence:'Gateway is starting'};
  return {state:s,label:'Needs attention',badge:'cooldown',dot:'attention',sentence:'Gateway needs attention'};
}
export function Badge({state,children}:{state:string;children?:ReactNode}){return <span className={`badge ${['available','healthy','running','200','good'].includes(state)?'good':['cooldown','429','buffered','warn'].includes(state)?'warn':['unavailable','error','502','403','bad'].includes(state)?'bad':'neutral'}`}><i/>{sentence(children||state)}</span>;}
// Only the first letter is capitalized, so a label such as "No clean proxy yet" reads as a sentence.
const sentence=(node:ReactNode):ReactNode=>{if(typeof node==='string')return node.charAt(0).toUpperCase()+node.slice(1);if(Array.isArray(node)){const i=node.findIndex(x=>typeof x==='string'&&x);return i<0?node:node.map((x,j)=>j===i?sentence(x):x);}return node;};
export function Empty({icon:Icon=Box,title,children,action}:{icon?:any;title:string;children:ReactNode;action?:ReactNode}){return <div className="empty"><Icon size={28}/><h3>{title}</h3><p>{children}</p>{action}</div>;}
export function Field({label,hint,children}:{label:string;hint?:string;children:ReactNode}){return <label className="field"><span>{label}</span>{children}{hint&&<small>{hint}</small>}</label>;}
// Only the switch itself changes the setting: the text beside it is not a click target, so a stray click on the words cannot flip it.
export function Toggle({checked,onChange,label,detail,name,disabled}:{checked:boolean;onChange:(x:boolean)=>void;label:string;detail?:string;name?:string;disabled?:boolean}){const id=useId();const tip=name?`${name}: ${label}`:undefined;return <div className="toggle-row"><span><strong id={id+'-label'}>{label}</strong>{detail&&<small id={id+'-detail'}>{detail}</small>}</span><input type="checkbox" role="switch" checked={checked} aria-label={tip} aria-labelledby={tip?undefined:id+'-label'} aria-describedby={detail?id+'-detail':undefined} title={tip} disabled={disabled} onChange={e=>onChange(e.target.checked)}/></div>;}
export function Logs({rows,compact=false,onSelect,selected}:{rows:LogRow[];compact?:boolean;onSelect?:(r:LogRow)=>void;selected?:string}){return rows.length?<div className="table-wrap"><table><thead><tr><th>Time</th><th>Model</th><th>Protocol</th>{!compact&&<th>Route</th>}<th>Result</th><th className="numeric">Duration</th></tr></thead><tbody>{rows.slice(0,compact?7:150).map(r=>{const go=onSelect&&r.hasDetail?()=>onSelect(r):undefined;return <tr key={r.id} title={r.error||'Request completed'} className={[go?'clickable':'',selected===r.id?'selected':''].join(' ').trim()||undefined} onClick={go} role={go&&'button'} tabIndex={go&&0} onKeyDown={go&&(e=>{if(e.key==='Enter'||e.key===' '){e.preventDefault();go();}})}><td className="mono muted">{time(r.time)}{dayOf(r.time)&&<span className="log-day">{dayOf(r.time)}</span>}</td><td className="truncate" title={r.model}>{r.model}</td><td><span className="protocol">{r.protocol}</span></td>{!compact&&<td>{r.route||'-'}</td>}<td><Badge state={statusState(r.status)}>{r.status}{r.status>=400?' · failed':' · complete'}</Badge></td><td className="numeric mono">{ms(r.ms)}</td></tr>;})}</tbody></table></div>:<Empty icon={Activity} title="Waiting for the first request">Connect a client or send a message in the playground. Actual activity will appear here.</Empty>;}
// The date of a time that is not today ("Dec 7"), so yesterday's requests are not read as today's; empty for today.
export const dayOf=(t:number)=>{const d=new Date(t);return d.toDateString()===new Date().toDateString()?'':d.toLocaleDateString([],{month:'short',day:'numeric'});};
export const when=(t:number)=>{if(!t)return '-';const d=Date.now()-t;if(d<0){const f=-d;if(f<60000)return 'in <1 min';if(f<3600000)return 'in '+Math.ceil(f/60000)+' min';if(f<86400000)return 'in '+Math.round(f/3600000)+' h';return new Date(t).toLocaleDateString();}if(d<60000)return 'just now';if(d<3600000)return Math.round(d/60000)+' min ago';if(d<86400000)return Math.round(d/3600000)+' h ago';return new Date(t).toLocaleDateString();};
export const compact=(n:number)=>n>=1e9?(n/1e9).toFixed(1)+'B':n>=1e6?(n/1e6).toFixed(1)+'M':n>=1e3?(n/1e3).toFixed(1)+'k':String(Math.round(n||0));
// Runs `fn` now and every `every` ms, but only while the window is visible; it runs again at once when the window comes back.
// A tick is skipped while the previous call is still running, so a slow gateway is not sent a growing pile of requests.
export function tickWhileVisible(fn:()=>unknown,every:number){let busy=false;const tick=()=>{if(document.hidden||busy)return;busy=true;Promise.resolve().then(fn).catch(()=>{}).finally(()=>{busy=false;});};tick();const id=setInterval(tick,every);document.addEventListener('visibilitychange',tick);return()=>{clearInterval(id);document.removeEventListener('visibilitychange',tick);};}
// Polls an admin endpoint while the component is mounted; `reload` refreshes immediately after an action.
export function usePoll<T>(path:string,every:number,enabled=true){
  const [box,setBox]=useState<{path:string;value:T}|null>(null);const [error,setError]=useState('');const seq=useRef({path,sent:0,applied:0});
  // A response is dropped if a newer one was already applied or the path changed meanwhile.
  const reload=useCallback(async()=>{
    if(seq.current.path!==path)seq.current={path,sent:0,applied:0};const s=seq.current,id=++s.sent;const fresh=()=>s===seq.current&&id>s.applied;
    try{const next=await api(path);if(fresh()){s.applied=id;setBox({path,value:next});setError('');}}catch(e:any){if(fresh())setError(e.message);}
  },[path]);
  useEffect(()=>{if(!enabled)return;return tickWhileVisible(reload,every);},[reload,every,enabled]);
  // The previous path's data stays visible while the new one loads (no flash when paging), but not once loading it has failed.
  return {data:box&&(box.path===path||!error)?box.value:null,error,reload};
}
// One cancellable action at a time: start() gives the signal to hand to api(), cancel() stops it. A dialog cancels its action when it
// closes, so nothing keeps running unseen; a page (onLeave false) lets it finish when the person switches to another page.
export function useCancel(onLeave=true){
  const ref=useRef<AbortController|null>(null);
  useEffect(()=>()=>{if(onLeave)ref.current?.abort();},[onLeave]);
  return {start:()=>{ref.current?.abort();const c=new AbortController();ref.current=c;return c.signal;},cancel:()=>{ref.current?.abort();ref.current=null;}};
}
export function Progress({value,label}:{value:number;label?:string}){return <div className="progress" role="progressbar" aria-valuenow={Math.round(value)} aria-valuemin={0} aria-valuemax={100} aria-label={label}><i style={{width:Math.max(2,Math.min(100,value))+'%'}}/></div>;}
export function QuotaRing({pct,tone='ok',size=28,label}:{pct:number;tone?:'ok'|'low'|'warn';size?:number;label?:string}){
  const clamped=Math.max(0,Math.min(100,Math.round(pct)));
  const stroke=size>=34?3.5:3;
  const r=(size-stroke)/2;
  const c=2*Math.PI*r;
  const offset=c*(1-clamped/100);
  return <span className={`quota-ring ${tone}`} style={{width:size,height:size}} role="meter" aria-valuenow={clamped} aria-valuemin={0} aria-valuemax={100} aria-label={label||`${clamped}% remaining`}>
    <svg width={size} height={size} viewBox={`0 0 ${size} ${size}`} aria-hidden="true">
      <circle className="quota-ring-track" cx={size/2} cy={size/2} r={r} strokeWidth={stroke}/>
      {clamped>0&&<circle className="quota-ring-fill" cx={size/2} cy={size/2} r={r} strokeWidth={stroke} strokeDasharray={c} strokeDashoffset={offset} strokeLinecap="round" transform={`rotate(-90 ${size/2} ${size/2})`}/>}
    </svg>
  </span>;
}
// Arrows wrap; Home/End select the first/last enabled tab. Only the selected tab is a tab stop.
export const tabKeys=(e:KeyboardEvent<HTMLElement>)=>{if(e.defaultPrevented||!['ArrowRight','ArrowLeft','Home','End'].includes(e.key))return;const tabs=[...e.currentTarget.querySelectorAll<HTMLElement>('[role=tab]')].filter(t=>!t.matches(':disabled,[aria-disabled="true"]'));const i=tabs.indexOf(e.target as HTMLElement);if(i<0)return;e.preventDefault();const t=tabs[e.key==='Home'?0:e.key==='End'?tabs.length-1:(i+(e.key==='ArrowRight'?1:-1)+tabs.length)%tabs.length];t.focus();t.click();};
// A dropdown in the app's own style (the browser's native list ignores the theme). It reads plain <option> children, so a
// <select> becomes a <Select> without restructuring. Keyboard: arrows, Home/End, Enter/Space, Escape, type to jump.
type Opt={value:string;label:string;disabled?:boolean};
function readOptions(children:ReactNode,out:Opt[]=[]):Opt[]{
  Children.forEach(children,child=>{
    if(!isValidElement(child))return;const props:any=child.props;
    if(child.type===Fragment)readOptions(props.children,out);
    else if(child.type==='option'){const label=Children.toArray(props.children).join('');out.push({value:String(props.value??label),label,disabled:!!props.disabled});}
  });return out;
}
export function Select({value,onChange,children,className='',disabled,...rest}:{value:string|number|undefined;onChange:(value:string)=>void;children:ReactNode;className?:string;disabled?:boolean;'aria-label'?:string;title?:string}){
  const options=readOptions(children);const current=String(value??'');const selected=options.find(o=>o.value===current);
  const [open,setOpen]=useState(false);const [active,setActive]=useState(-1);const [up,setUp]=useState(false);const [place,setPlace]=useState<CSSProperties>({});
  const root=useRef<HTMLDivElement>(null);const list=useRef<HTMLUListElement>(null);const typed=useRef({text:'',at:0});const id=useId();
  const enabled=(i:number)=>i>=0&&i<options.length&&!options[i].disabled;
  // The menu is drawn over the whole page (in <body>, at the trigger's place on screen), so a card that hides its overflow cannot cut it off.
  const openMenu=()=>{
    if(disabled||!root.current)return;const box=root.current.getBoundingClientRect();const below=window.innerHeight-box.bottom,above=box.top;
    const flip=below<Math.min(300,options.length*34+12)&&above>below;setUp(flip);
    setPlace({position:'fixed',left:box.left,minWidth:box.width,maxHeight:Math.max(120,Math.min(288,(flip?above:below)-14)),...(flip?{top:'auto',bottom:window.innerHeight-box.top+6}:{top:box.bottom+6,bottom:'auto'})});
    setActive(Math.max(0,options.findIndex(o=>o.value===current)));setOpen(true);
  };
  const close=()=>setOpen(false);
  const pick=(i:number)=>{if(!enabled(i))return;const o=options[i];close();if(o.value!==current)onChange(o.value);};
  // Closes on a click elsewhere, and when the page scrolls or resizes under it (scrolling the menu's own list is fine).
  useEffect(()=>{
    if(!open)return;
    const away=(e:MouseEvent)=>{const t=e.target as Node;if(!root.current?.contains(t)&&!list.current?.contains(t))close();};
    const scrolled=(e:Event)=>{if(!(e.target instanceof Node&&list.current?.contains(e.target)))close();};
    document.addEventListener('mousedown',away);window.addEventListener('scroll',scrolled,true);window.addEventListener('resize',close);
    return()=>{document.removeEventListener('mousedown',away);window.removeEventListener('scroll',scrolled,true);window.removeEventListener('resize',close);};
  },[open]);
  // A menu wider than the room to its right moves left to stay on screen.
  useLayoutEffect(()=>{if(!open||!list.current)return;const m=list.current.getBoundingClientRect();if(m.right>window.innerWidth-8)setPlace(p=>({...p,left:Math.max(8,window.innerWidth-8-m.width)}));},[open]);
  // Only the menu's own list scrolls to the highlighted option: scrollIntoView also scrolled the cards and the page sideways.
  useEffect(()=>{const l=list.current,a=l?.querySelector<HTMLElement>('[data-active="true"]');if(!open||!l||!a)return;if(a.offsetTop<l.scrollTop)l.scrollTop=a.offsetTop;else if(a.offsetTop+a.offsetHeight>l.scrollTop+l.clientHeight)l.scrollTop=a.offsetTop+a.offsetHeight-l.clientHeight;},[open,active]);
  const move=(from:number,step:number)=>{let i=from;for(let n=0;n<options.length;n++){i=(i+step+options.length)%options.length;if(enabled(i))return i;}return from;};
  function onKey(e:KeyboardEvent<HTMLButtonElement>){
    if(disabled)return;
    if(!open){if(['ArrowDown','ArrowUp','Enter',' '].includes(e.key)){e.preventDefault();openMenu();}return;}
    if(e.key==='Escape'){e.preventDefault();close();}
    else if(e.key==='ArrowDown'){e.preventDefault();setActive(a=>move(a,1));}
    else if(e.key==='ArrowUp'){e.preventDefault();setActive(a=>move(a,-1));}
    else if(e.key==='Home'){e.preventDefault();setActive(move(-1,1));}
    else if(e.key==='End'){e.preventDefault();setActive(move(options.length,-1));}
    else if(e.key==='Enter'||e.key===' '){e.preventDefault();pick(active);}
    else if(e.key==='Tab')close();
    else if(e.key.length===1&&!e.ctrlKey&&!e.metaKey){const now=Date.now();typed.current={text:(now-typed.current.at<700?typed.current.text:'')+e.key.toLowerCase(),at:now};const hit=options.findIndex(o=>!o.disabled&&o.label.toLowerCase().startsWith(typed.current.text));if(hit>=0)setActive(hit);}
  }
  return <div ref={root} className={`select ${open?'open':''} ${up?'up':''} ${className}`.trim()}>
    <button type="button" className="select-trigger" role="combobox" aria-haspopup="listbox" aria-expanded={open} aria-controls={open?id:undefined} aria-activedescendant={open&&active>=0?`${id}-${active}`:undefined} disabled={disabled} {...rest} onClick={e=>{e.preventDefault();open?close():openMenu();}} onKeyDown={onKey}>
      <span className="select-value">{selected?.label??current}</span><ChevronDown size={15} className="select-chevron" aria-hidden="true"/>
    </button>
    {open&&createPortal(<ul ref={list} id={id} className="select-menu" role="listbox" aria-label={rest['aria-label']} style={place}>
      {options.map((o,i)=><li key={o.value+i} id={`${id}-${i}`} role="option" aria-selected={o.value===current} aria-disabled={o.disabled||undefined} data-active={i===active} className={`${o.value===current?'chosen':''} ${o.disabled?'disabled':''}`.trim()} onMouseEnter={()=>enabled(i)&&setActive(i)} onMouseDown={e=>e.preventDefault()} onClick={e=>{e.preventDefault();pick(i);}}><span>{o.label}</span>{o.value===current&&<Check size={14} aria-hidden="true"/>}</li>)}
    </ul>,document.body)}
  </div>;
}
