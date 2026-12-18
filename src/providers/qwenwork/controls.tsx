import {useEffect,useState} from 'react';
import {Button,Field,Select,Toggle} from '../../ui';
import {api} from '../../api';
import type {QOptions} from '../../../backend/providers/qwenwork/options';

const fields=[
  ['paceMs','Request interval (ms)',100,10000],
  ['rateSeconds','Rate limit cooldown (seconds)',5,3600],
  ['balanceMinutes','Credit cooldown (minutes)',1,60],
  ['refreshMinutes','Quota and balance refresh (minutes)',0,1440],
  ['loginMinutes','Sign-in timeout (minutes)',1,30]
] as const;
const call=(action:string,data:object={})=>api('/admin/qwenwork/accounts',{action,...data});
export function QwenSettings(){
  const [values,set]=useState<QOptions>();
  const [saved,baseline]=useState<QOptions>();
  const changed=JSON.stringify(saved)!==JSON.stringify(values);
  const [message,note]=useState('');
  const [busy,lock]=useState(false);
  async function load(){
    lock(true);note('');
    try{const initial=await call('settings');set(initial);baseline(initial);}catch(e){note((e as Error).message);}finally{lock(false);}
  }
  async function save(){
    lock(true);note('');
    try{const next=await call('saveSettings',{options:values});set(next);baseline(next);note('Settings saved.');}catch(e){note((e as Error).message);}finally{lock(false);}
  }
  useEffect(()=>{void load();},[]);
  return <section className="section-block qw-settings">
    {changed&&<div className="unsaved-edits"><span>Unsaved changes</span><Button disabled={busy} onClick={()=>{set(saved);note('');}}>Discard</Button></div>}
    <h2>Requests and account refresh</h2>
    {!values&&!busy&&message&&<Button onClick={()=>void load()}>Reload settings</Button>}
    {values&&<>
      <div className="qw-grid">{fields.map(([id,label,min,max])=><Field key={id} label={label}>
        <input type="number" disabled={busy} min={min} max={max} value={Number.isNaN(values[id])?'':values[id]}
          onChange={e=>set({...values,[id]:e.target.valueAsNumber})}/>
      </Field>)}
      <Field label="Default reasoning effort"><Select value={values.effort} disabled={busy} onChange={effort=>set({...values,effort})}>
        {['auto','low','medium','high','none'].map(x=><option key={x} value={x}>{x==='auto'?'Model default':x}</option>)}
      </Select></Field></div>
      <small>Zero disables automatic refresh. Each credit cooldown doubles up to one hour. Client effort settings take priority where supported.</small>
      <Toggle label="Use cached or fallback models during outages" checked={values.fallback} disabled={busy} onChange={fallback=>set({...values,fallback})}/>
      <div className="wb-bar"><Button variant="primary" disabled={busy} onClick={()=>void save()}>Save settings</Button><Button disabled={busy} onClick={()=>void load()}>Revert</Button></div>
    </>}
    {message&&<p role="status">{message}</p>}
  </section>;
}
type Info={usage:{requests:number;errors:number;input:number;output:number;ms:number};problems:{time:number;operation:string;code:number}[];
  history:{time:string;before:number;after:number;delta:number}[];plan:Record<string,string|number|boolean>;balance:Record<string,number>;
  checked?:number;balanceChecked?:number;expires:number;sessionExpires?:number;accountModels:number};
export function QwenDetails({uid,revision}:{uid:string;revision:number}){
  const [info,set]=useState<Info>();
  const [error,warn]=useState('');
  useEffect(()=>{
    let live=true;
    function refresh(){void call('details',{uid}).then(r=>{if(live){set(r);warn('');}},e=>{if(live)warn(e.message);});}
    refresh();const timer=setInterval(refresh,30000);
    return ()=>{live=false;clearInterval(timer);};
  },[uid,revision]);
  if(error)return <p role="alert">{error}</p>;
  if(!info)return <small>Loading account details…</small>;
  const u=info.usage;
  const bars=info.history.slice(0,30).reverse();
  const max=Math.max(1,...bars.map(x=>Math.abs(x.delta)));
  const date=(n?:number)=>n?new Date(n).toLocaleString():'—';
  return <>
    <strong>Last 30 days</strong>
    <div className="qw-grid">{[['Requests',u.requests],['Failed',u.errors],['Input tokens',u.input],['Output tokens',u.output],['Average latency',u.requests?Math.round(u.ms/u.requests)+' ms':'—'],['Models',info.accountModels]].map(([k,v])=><div key={k}><small>{k}</small><strong>{v.toLocaleString()}</strong></div>)}</div>
    <div className="qw-grid"><div><small>Plan</small>{Object.entries(info.plan).map(([k,v])=><div key={k}>{k.replaceAll('_',' ')} · {String(v)}</div>)}</div>
      <div><small>Balance checked · {date(info.balanceChecked)}</small>{Object.entries(info.balance).map(([k,v])=><div key={k}>{k} · {v.toLocaleString()}</div>)}</div>
      <div><small>Quota checked · {date(info.checked)}</small>Login expires · {date(info.expires)}<br/>Model session expires · {date(info.sessionExpires)}</div>
    </div>
    <div><strong>Quota changes</strong>
      {bars.length?<><div className="qw-bars">{bars.map((e,i)=><span key={i} title={new Date(e.time).toLocaleString()+' · '+e.delta} style={{height:Math.max(3,100*Math.abs(e.delta)/max)+'%',background:e.delta>0?'var(--green)':'var(--accent)'}}/>)}</div>
      <small>Observed decreases · {bars.reduce((sum,e)=>sum+Math.max(0,-e.delta),0).toLocaleString()} · Latest {bars.length} changes, including top-ups. Open credit history for exact values.</small></>:<small>Changes appear after the reported quota changes.</small>}
    </div>
    <details><summary>Recent account errors ({info.problems.length})</summary>
      {info.problems.map((e,i)=><div key={i}>{date(e.time)} · {e.operation} · HTTP {e.code}</div>)}
    </details>
  </>;
}
