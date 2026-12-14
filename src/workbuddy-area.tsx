import {useEffect,useRef,useState} from 'react';
import {ArrowLeft,Network,RefreshCw,Play,Server} from 'lucide-react';
import {api} from './api';
import {Button,Field,Select,Toggle,type Snapshot} from './ui';
import {ProviderRoutesDialog,providerRouteText} from './provider-routes';
import type {inspectWorkbuddy} from '../backend/workbuddy';
import type {Provider} from '../backend/types';
import {WorkbuddyAccounts} from './workbuddy-accounts';
import './workbuddy.css';

type Report=Awaited<ReturnType<typeof inspectWorkbuddy>>;
type Props={data:Snapshot;act:(name:string,path:string,body:unknown,success:string)=>Promise<boolean>;pending:string;back:()=>void;play:(id:string)=>void};
export function WorkbuddyArea(props:Props){
  const provider=props.data.settings.providers.find(p=>p.kind==='workbuddy');
  if(!provider)return <Button onClick={props.back}>Back to providers</Button>;
  return <Panel {...props} provider={provider} key={provider.id}/>;
}

function Panel({data,provider:p,act,pending,back,play}:Props&{provider:Provider}){
  const [base,setBase]=useState(p.baseUrl);
  const [key,setKey]=useState(p.apiKey);
  const [revision,setRevision]=useState(0);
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
  const changed=base.trim()!==p.baseUrl||key!==p.apiKey;
  const current=data.models.filter(m=>m.providerId===p.id);
  const active=new Set(current.map(m=>m.upstreamId));
  const rows=report?.catalog||[];
  const shown=rows.filter(m=>(region==='All'||m.region===region)&&[m.id,m.name,m.vendor].join(' ').toLowerCase().includes(search.trim().toLowerCase()));
  const chosen=rows.filter(m=>every?!m.paidVariantOf:selected.includes(m.id));
  const health=report?.health;
  async function inspect(){
    const id=++sequence.current;
    setError('');setBusy(true);setCapacity({});
    try{
      const result=await api('/admin/workbuddy/inspect',{baseUrl:base.trim(),apiKey:key.trim()});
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
    const body={...p,baseUrl:base.trim(),apiKey:key.trim(),enabled:true,selected:every?[]:chosen.map(m=>m.id)};
    setBusy(true);setError('');
    try{
      if(!await act('provider','/admin/providers',body,'WorkBuddy saved'))return;
      setKey(key.trim()?'••••••••':'');
      setBase(report.baseUrl);
      if(!await act('discover','/admin/discover',{providerId:p.id},'WorkBuddy models refreshed'))
        setError('Settings saved. Catalog refresh failed. Check the connection and try again.');
    }finally{setBusy(false);}
  }
  async function check(id:string){
    setBusy(true);setError('');
    try{
      const r=await api('/admin/workbuddy/capacity',{id});
      setCapacity(old=>({...old,[id]:r.available+' of '+r.total+' available'}));
    }catch(e){setError((e as Error).message);}
    finally{setBusy(false);}
  }
  const route=providerRouteText(p,data);
  let local=false;
  try{local=['localhost','127.0.0.1','[::1]'].includes(new URL(base).hostname);}catch{}
  return <div className="wb">
    <div className="wb-bar">
      <Button onClick={back}><ArrowLeft size={15}/>Providers</Button>
      <span className="toolbar-spacer"/>
      {p.enabled&&<Button disabled={locked} onClick={()=>void act('provider','/admin/providers',{...p,enabled:false},'WorkBuddy disabled')}>Disable WorkBuddy</Button>}
      <Button disabled={locked} onClick={()=>setRouting(true)}><Network size={15}/>Routing</Button>
    </div>
    <section className="section-block form-section">
      <div className="wb-bar"><Server size={18}/><h2>Panel connection</h2><span className="inline-label">{p.enabled?'Enabled':'Disabled'}</span></div>
      <p className="subtle">Use the address and API key of your running workbuddy2api panel. Account changes apply to the connected panel.</p>
      <div className="wb-connect">
        <Field label="Panel API URL"><input disabled={locked} value={base} onChange={e=>{setRevision(n=>n+1);setBase(e.target.value);setReport(null);}}/></Field>
        <Field label="Panel API key"><input disabled={locked} type="password" autoComplete="off" value={key} placeholder="Optional if the panel allows it"
          onFocus={e=>e.currentTarget.select()} onChange={e=>{setRevision(n=>n+1);setKey(e.target.value);setReport(null);}}/></Field>
        <Button disabled={locked||!base.trim()} onClick={()=>void inspect()}><RefreshCw size={15}/>{busy?'Working…':'Load models'}</Button>
      </div>
      <p className="subtle">{local?'Local panel on the gateway machine. The panel controls its own upstream connection.':'Route to panel: '+route}</p>
      {error&&<p role="alert" className="pg-error">{error}</p>}
    </section>
    <WorkbuddyAccounts key={revision} baseUrl={base.trim()} apiKey={key.trim()} onChange={()=>{if(report)void inspect();}}/>
    {report&&<>
      {health?<section className="section-block wb-health" aria-label="WorkBuddy account health">
        <div><small>Panel</small><strong>{health.ready?'Ready':'Unavailable'}</strong></div>
        <div><small>Healthy accounts</small><strong>{health.healthy} / {health.total}</strong></div>
        <div><small>Regions ready</small><strong>{[health.cn?'CN':'',health.global?'Global':''].filter(Boolean).join(' + ')||'None'}</strong></div>
        <div><small>Low / zero credit</small><strong>{health.lowCredit} / {health.zeroCredit}</strong></div>
        <div><small>Sign-in needed</small><strong>{health.reauth}</strong></div>
      </section>:<p className="subtle">Panel health unavailable. The model catalog is still accessible.</p>}
      <section className="section-block">
        <div className="section-top wb-bar"><h2>Models</h2><span>{chosen.length} of {rows.length} selected</span><span className="toolbar-spacer"/>
          <Button variant="primary" disabled={locked||!chosen.length||chosen.length>2000&&!every} onClick={()=>void save()}>{p.enabled?'Save and refresh':'Enable and import'}</Button>
        </div>
        <div className="wb-filters">
          <input type="search" aria-label="Search WorkBuddy models" placeholder="Search models or vendors" value={search} onChange={e=>setSearch(e.target.value)}/>
          <Select aria-label="Region" value={region} onChange={setRegion}>{['All','CN','Global','Default'].map(r=><option key={r} value={r}>{r==='All'?'All regions':r}</option>)}</Select>
          <Toggle label="Follow panel catalog" checked={every} disabled={locked} onChange={value=>{setEvery(value);if(!value)setSelected(chosen.map(m=>m.id));}}/>
          {!every&&<Button disabled={locked} onClick={()=>setSelected([])}>Clear selection</Button>}
        </div>
        <p className="subtle wb-note">Requests can spend credits. Rates may change. Paid alternatives require explicit selection. Capacity checks send no prompts.</p>
        <div className="table-wrap"><table><thead><tr><th>Model</th><th>Region</th><th>Credit rate</th><th>Context</th><th>Features</th><th>Actions</th></tr></thead>
          <tbody>{shown.map(m=><tr key={m.id}>
            <td><label className="wb-model"><input type="checkbox" checked={every?!m.paidVariantOf:selected.includes(m.id)} disabled={locked}
              onChange={e=>{const ids=every?chosen.map(r=>r.id):selected;setEvery(false);setSelected(e.target.checked?[...ids,m.id]:ids.filter(x=>x!==m.id));}}/>{m.id}</label>
              {m.name!==m.id&&<small>{m.name}</small>}</td>
            <td>{m.region}</td><td>{m.promoCredits||m.credits||'Unknown'}{m.promo&&<small>{m.promo}</small>}{m.paidVariantOf&&<small>Paid alternative</small>}</td>
            <td>{m.context_length?m.context_length.toLocaleString():'—'}</td>
            <td>{[m.reasoning?'Reasoning':'',m.modalities?'Vision':'',m.tool_call?'Tools':''].filter(Boolean).join(', ')||'—'}</td>
            <td>{!changed&&p.enabled?<div className="wb-bar"><Button disabled={locked} onClick={()=>void check(m.id)}>Capacity</Button>
              {active.has(m.id)&&<Button onClick={()=>play(p.id+'/'+m.id)}><Play size={13}/>Playground</Button>}
              {capacity[m.id]&&<small>{capacity[m.id]}</small>}</div>:'Save to use'}</td>
          </tr>)}</tbody></table></div>
        {!shown.length&&<p className="wb-note">No models match these filters.</p>}
      </section>
    </>}
    {routing&&<ProviderRoutesDialog provider={p} data={data} onClose={()=>setRouting(false)}
      onSave={routes=>act('provider','/admin/providers',{...p,routes},'WorkBuddy routes saved')}/>}
  </div>;
}
