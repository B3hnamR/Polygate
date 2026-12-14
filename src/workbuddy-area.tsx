import {useEffect,useRef,useState} from 'react';
import {ArrowLeft,Network,RefreshCw,Play} from 'lucide-react';
import {api} from './api';
import {Button,Select,Toggle,type Snapshot} from './ui';
import {ProviderRoutesDialog,providerRouteText} from './provider-routes';
import type {inspectWorkbuddy} from '../backend/workbuddy';
import type {Provider} from '../backend/types';
import {QwenSettings} from './qwenwork-controls';
import {WorkbuddyAccounts} from './workbuddy-accounts';
import './workbuddy.css';

type BaseReport=Awaited<ReturnType<typeof inspectWorkbuddy>>;
type Report=Omit<BaseReport,'catalog'>&{catalog:(BaseReport['catalog'][number]&{aliases?:string[];toggle?:boolean;effort?:string;source?:string})[]};
type Props={kind:'qwenwork'|'workbuddy';data:Snapshot;act:(name:string,path:string,body:unknown,success:string)=>Promise<boolean>;pending:string;back:()=>void;play:(id:string)=>void};
export function WorkbuddyArea(props:Props){
  const provider=props.data.settings.providers.find(p=>p.kind===props.kind);
  if(!provider)return <Button onClick={props.back}>Back to providers</Button>;
  return <Panel {...props} provider={provider} key={provider.kind}/>;
}

function Panel({data,provider:p,act,pending,back,play}:Props&{provider:Provider}){
  const qwen=p.kind==='qwenwork';
  const name=qwen?'QwenWork':'WorkBuddy';
  const [report,setReport]=useState<Report|null>(null);
  const [busy,setBusy]=useState(false);
  const [error,setError]=useState('');
  const [routing,setRouting]=useState(false);
  const [region,setRegion]=useState('All');
  const [search,setSearch]=useState('');
  const [every,setEvery]=useState(!p.selected?.length);
  const [selected,setSelected]=useState<string[]>(p.selected||[]);
  const [capacity,setCapacity]=useState<Record<string,string>>({});
  const sequence=useRef(0);
  const locked=!!pending||busy;
  const current=data.models.filter(m=>m.providerId===p.id);
  const active=new Set(current.map(m=>m.upstreamId));
  const rows=report?.catalog||[];
  const shown=rows.filter(m=>(region==='All'||m.region===region)&&[m.id,m.name,m.vendor,...(m.aliases||[])].join(' ').toLowerCase().includes(search.trim().toLowerCase()));
  const chosen=rows.filter(m=>every?!m.paidVariantOf:selected.includes(m.id));
  const health=report?.health;
  async function inspect(){
    const id=++sequence.current;
    setError('');setBusy(true);setCapacity({});
    try{
      const result=await api('/admin/'+p.kind+'/inspect',{});
      if(id===sequence.current)setReport(result);
    }catch(e){if(id===sequence.current){setError((e as Error).message);setReport(null);}}
    finally{if(id===sequence.current)setBusy(false);}
  }
  useEffect(()=>{
    if(p.enabled)void inspect();
    return ()=>{++sequence.current;};
  },[]);
  async function save(){
    if(!report||!chosen.length||locked)return;
    const body={...p,enabled:true,selected:every?[]:chosen.map(m=>m.id)};
    setBusy(true);setError('');
    try{
      if(!await act('provider','/admin/providers',body,name+' saved'))return;
      if(!await act('discover','/admin/discover',{providerId:p.id},name+' models refreshed'))
        setError('Settings saved. Catalog refresh failed. Check the connection and try again.');
    }finally{setBusy(false);}
  }
  async function check(id:string){
    setBusy(true);setError('');
    try{
      const r=await api('/admin/'+p.kind+'/capacity',{id});
      setCapacity(old=>({...old,[id]:r.available+' of '+r.total+' available'}));
    }catch(e){setError((e as Error).message);}
    finally{setBusy(false);}
  }
  const route=providerRouteText(p,data);
  return <div className="wb">
    <div className="wb-bar">
      <Button onClick={back}><ArrowLeft size={15}/>Providers</Button>
      <span className="toolbar-spacer"/>
      {p.enabled&&<Button disabled={locked} onClick={()=>void act('provider','/admin/providers',{...p,enabled:false},name+' disabled')}>Disable {name}</Button>}
      <Button disabled={locked} onClick={()=>setRouting(true)}><Network size={15}/>Routing</Button>
    </div>
    {qwen&&<QwenSettings/>}
    <WorkbuddyAccounts qwen={qwen} onChange={available=>{if(available)void inspect();else{++sequence.current;setBusy(false);setReport(null);setError('');}}}/>
    <div className="wb-bar"><Button disabled={locked} onClick={()=>void inspect()}><RefreshCw size={15}/>{busy?'Loading…':'Load models'}</Button>
      <span className="subtle">Route · {route}</span></div>
    {error&&<p role="alert" className="pg-error">{error}</p>}
    {report&&<>
      {health?<section className="section-block wb-health" aria-label={name+' account health'}>
        <div><small>Active accounts</small><strong>{health.healthy} / {health.total}</strong></div>
        {qwen?<div><small>Available models</small><strong>{rows.length}</strong></div>:<div><small>Regions ready</small><strong>{[health.cn?'CN':'',health.global?'Global':''].filter(Boolean).join(' + ')||'None'}</strong></div>}
        <div><small>{qwen?'Low / zero quota':'Low / zero credit'}</small><strong>{health.lowCredit} / {health.zeroCredit}</strong></div>
        <div><small>Sign-in needed</small><strong>{health.reauth}</strong></div>
      </section>:<p className="subtle">Account health unavailable. The model catalog is still accessible.</p>}
      {qwen&&rows.some(m=>m.source)&&<p role="status">Live discovery was incomplete. Cached or fallback entries may have outdated prices and availability.</p>}
      <section className="section-block">
        <div className="section-top wb-bar"><h2>Models</h2><span>{chosen.length} of {rows.length} selected</span><span className="toolbar-spacer"/>
          <Button variant="primary" disabled={locked||!chosen.length||chosen.length>2000&&!every} onClick={()=>void save()}>{p.enabled?'Save and refresh':'Enable and import'}</Button>
        </div>
        <div className="wb-filters">
          <input type="search" aria-label={'Search '+name+' models'} placeholder="Search models or vendors" value={search} onChange={e=>setSearch(e.target.value)}/>
          <Select aria-label={qwen?'Protocol':'Region'} value={region} onChange={setRegion}>{(qwen?['All','Chat','Messages']:['All','CN','Global','Default']).map(r=><option key={r} value={r}>{r==='All'?(qwen?'All protocols':'All regions'):r}</option>)}</Select>
          <Toggle label={'Follow '+name+' catalog'} checked={every} disabled={locked} onChange={value=>{setEvery(value);if(!value)setSelected(chosen.map(m=>m.id));}}/>
          {!every&&<Button disabled={locked} onClick={()=>setSelected([])}>Clear selection</Button>}
        </div>
        <p className="subtle wb-note">Requests can spend credits. Rates may change.{!qwen&&' Paid alternatives require explicit selection.'} Capacity checks send no prompts.</p>
        <div className="table-wrap"><table><thead><tr><th>Model</th><th>{qwen?'Protocol':'Region'}</th><th>Credit rate</th><th>Context</th><th>Features</th><th>Actions</th></tr></thead>
          <tbody>{shown.map(m=><tr key={m.id}>
            <td><label className="wb-model"><input type="checkbox" checked={every?!m.paidVariantOf:selected.includes(m.id)} disabled={locked}
              onChange={e=>{const ids=every?chosen.map(r=>r.id):selected;setEvery(false);setSelected(e.target.checked?[...ids,m.id]:ids.filter(x=>x!==m.id));}}/>{m.id}</label>
              {m.name!==m.id&&<small>{m.name}</small>}{m.source&&<small>{m.source} · access unverified</small>}{!!m.aliases?.length&&<small>Aliases · {m.aliases.join(", ")}</small>}</td>
            <td>{m.region}</td><td>{m.promoCredits||m.credits||'Unknown'}{m.promo&&<small>{m.promo}</small>}{m.paidVariantOf&&<small>Paid alternative</small>}</td>
            <td>{m.context_length?m.context_length.toLocaleString():'—'}{qwen&&<small>Output · {m.maxOutput?.toLocaleString()||'Unknown'}</small>}</td>
            <td>{[m.reasoning?'Reasoning':'',m.modalities?'Vision':'',m.tool_call?'Tools':''].filter(Boolean).join(', ')||'—'}{m.effort&&<small>Effort · {m.effort}</small>}{m.toggle&&<small>Thinking toggle</small>}</td>
            <td>{p.enabled?<div className="wb-bar"><Button disabled={locked} onClick={()=>void check(m.id)}>Capacity</Button>
              {active.has(m.id)&&<Button onClick={()=>play(p.id+'/'+m.id)}><Play size={13}/>Playground</Button>}
              {capacity[m.id]&&<small>{capacity[m.id]}</small>}</div>:'Save to use'}</td>
          </tr>)}</tbody></table></div>
        {!shown.length&&<p className="wb-note">No models match these filters.</p>}
      </section>
    </>}
    {routing&&<ProviderRoutesDialog provider={p} data={data} onClose={()=>setRouting(false)}
      onSave={routes=>act('provider','/admin/providers',{...p,routes},name+' routes saved')}/>}
  </div>;
}
