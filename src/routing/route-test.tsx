import {useEffect,useRef,useState} from 'react';
import {Check,TriangleAlert,X,FlaskConical} from 'lucide-react';
import {api,isCancelled} from '../api';
import {Button,useCancel} from '../ui';
import type {Provider,Route} from '../../shared/contracts/types';
// Testing a route means sending something through it, and what is sent depends on the provider: OpenCode Free and Kilo answer different
// questions and have different limits. The dialog lets the user pick which provider the test goes through.
type Result={ok:boolean;status:number;latency?:number;chat:string;summary:string;provider?:string;model?:string;regions?:{region:string;exitIp:string;ok:boolean;chat:string;latency?:number;summary:string}[]};
const regionWord:Record<string,string>={ok:'Answered','used-up':'Free limit reached','provider-limit':'Provider limit (429)',limited:'Kilo limit reached',refused:'Refused',busy:'Rate limited (429)',incomplete:'Answer cut short',unknown:'No answer'};
const nameOf=(p:Provider)=>p.kind==='free'?'OpenCode Free':p.kind==='kilo'?'Kilo Free':p.name;
const detail=(p:Provider)=>p.kind==='free'?'Checks its model list, then sends one chat request and reads the daily allowance.'
  :p.kind==='kilo'?'Reads its model list, then sends one small chat request. That request counts against Kilo’s free allowance.'
  :p.kind==='opencode'?'Sends one small chat request to that OpenCode server.':'Reads its model list, then sends one small chat request.';
const carries=(route:Route,p:Provider)=>!route.only||route.only===p.kind;
export function RouteTestDialog({route,providers,onClose,onDone}:{route:Route;providers:Provider[];onClose:()=>void;onDone:()=>void}){
  const enabled=providers.filter(p=>p.enabled&&p.kind!=='zai'); // Z.ai never goes through a route (backend/zai.ts).
  const usable=enabled.filter(p=>carries(route,p));
  const [chosen,setChosen]=useState((usable.find(p=>p.kind==='free')||usable[0])?.id||'');
  const [busy,setBusy]=useState(false);const [error,setError]=useState('');const [result,setResult]=useState<Result|null>(null);const [stopped,setStopped]=useState(false);
  const {start,cancel}=useCancel();
  // Closing while a test runs cancels it (the gateway stops it too); nothing is left running unseen.
  const close=()=>{cancel();onClose();};
  const box=useRef<HTMLDivElement>(null);const first=useRef<HTMLInputElement>(null);const closing=useRef(onClose);
  useEffect(()=>{closing.current=close;});
  useEffect(()=>{const opener=document.activeElement as HTMLElement|null;first.current?.focus();return()=>opener?.focus();},[]);
  useEffect(()=>{const key=(e:KeyboardEvent)=>{
    if(e.key==='Escape'){if(!e.defaultPrevented)closing.current();}
    else if(e.key==='Tab'&&box.current){const f=[...box.current.querySelectorAll<HTMLElement>('a[href],button:not([disabled]),input:not([disabled])')];const i=f.indexOf(document.activeElement as HTMLElement);if(!f.length)e.preventDefault();else if(e.shiftKey?i<=0:(i<0||i===f.length-1)){e.preventDefault();f[e.shiftKey?f.length-1:0].focus();}}
  };document.addEventListener('keydown',key);return()=>document.removeEventListener('keydown',key);},[busy]);
  async function run(){
    setBusy(true);setError('');setResult(null);setStopped(false);
    try{setResult(await api('/admin/routes/test',{id:route.id,providerId:chosen},start()));onDone();}
    catch(e:any){if(isCancelled(e))setStopped(true);else{setError(e.message||'The test failed');onDone();}}finally{setBusy(false);}
  }
  const good=result?.chat==='ok';
  return <div className="dialog-backdrop" onMouseDown={e=>{if(e.target===e.currentTarget)close();}}>
    <div ref={box} className="dialog" role="dialog" aria-modal="true" aria-label={`Test ${route.name}`}>
      <header className="dialog-head"><FlaskConical size={16}/><h2>Test {route.name}</h2><span className="toolbar-spacer"/><button type="button" className="icon-button" aria-label="Close" onClick={close}><X size={16}/></button></header>
      <div className="dialog-body">
        <p className="subtle">Pick the provider to send through this route. Each provider has its own limits, so a route can pass for one and fail for another.</p>
        {route.id==='psiphon'&&<div className="dialog-note info"><Check size={16}/><p>Tests up to four Psiphon regions at a time, each through its own exit.</p></div>}
        {route.id==='surfshark'&&<div className="dialog-note info"><Check size={16}/><p>Tests up to four Surfshark locations at a time, each through its own exit.</p></div>}
        {route.only&&<div className="dialog-note info"><Check size={16}/><p>This relay carries {route.only==='kilo'?'Kilo':route.only} only, so other providers cannot be tested through it.</p></div>}
        <fieldset className="choices" disabled={busy}>
          {enabled.length?enabled.map(p=>{const ok=carries(route,p);return <label key={p.id} className={'choice'+(chosen===p.id?' selected':'')+(ok?'':' disabled')}>
            <input ref={p.id===chosen?first:undefined} type="radio" name="test-provider" disabled={!ok} checked={chosen===p.id} onChange={()=>setChosen(p.id)}/>
            <span><strong>{nameOf(p)}</strong><small>{ok?detail(p):`This relay carries ${route.only==='kilo'?'Kilo':route.only} only.`}</small></span></label>;}):<p className="subtle">No provider is enabled. Enable one on the Providers page.</p>}
        </fieldset>
        {result&&<div className={`dialog-note ${good?'good':'warn'}`} role="status">{good?<Check size={16}/>:<TriangleAlert size={16}/>}<p>{result.summary}{result.regions&&result.model&&<> <span className="subtle">Model tested: {result.model}</span></>}{result.latency!==undefined&&!result.regions&&<> <span className="subtle">({result.latency} ms to reach it)</span></>}{good&&<> <span className="subtle">One model was asked. Another model can still be refused or run out on its own.</span></>}</p></div>}
        {result?.regions&&<ul className="test-regions" aria-label={`Each ${route.name} region`}>{result.regions.map(r=><li key={r.region} className={r.chat==='ok'?'ok':['busy','provider-limit','used-up','limited'].includes(r.chat)?'warn':'bad'} title={r.summary}><strong className="mono">{r.region}</strong><span className="mono">{r.exitIp||'-'}</span><span className="test-region-status">{regionWord[r.chat]||r.chat}</span><span className="subtle">{r.latency!==undefined?`${r.latency} ms`:''}</span></li>)}</ul>}
        {stopped&&<div className="dialog-note info" role="status"><X size={16}/><p>Test cancelled. The route was left as it was.</p></div>}
        {error&&<div className="dialog-note error" role="alert"><TriangleAlert size={16}/><p>{error}</p></div>}
        <div className="dialog-actions"><Button variant="primary" disabled={busy||!chosen} onClick={()=>void run()}><FlaskConical size={14}/>{busy?'Testing…':result||error?'Test again':'Run test'}</Button>{busy?<Button onClick={cancel}><X size={14}/>Cancel</Button>:<Button onClick={close}>Close</Button>}</div>
      </div>
    </div>
  </div>;
}
