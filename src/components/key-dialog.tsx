import {useMemo,useState,type ReactNode} from 'react';
import {Check,Copy,KeyRound} from 'lucide-react';
import {api} from '../api';
import {Dialog} from '../pages/mcp';
import {ModelChecklist} from './model-pick';
import {Button,Field,Toggle,type Snapshot} from '../ui';

type KeyInfo=Snapshot['settings']['keys'][number];
// The expiry is saved as the end of a local day, so it is read back as a local day too (the UTC date can be the next day west of Greenwich).
const localDate=(t:number)=>{const d=new Date(t);return `${d.getFullYear()}-${String(d.getMonth()+1).padStart(2,'0')}-${String(d.getDate()).padStart(2,'0')}`;};
const text=(n?:number)=>n?String(n):'';

// Creates or edits a client API key with everything it can carry: limits, a budget, an expiry and the models it may use.
// A new key's secret is shown once here, ready to copy. `tools` are the extra actions of a saved key (reset usage, new secret, delete).
export function KeyDialog({data,initial,tools,onClose,onSaved,copy}:{data:Snapshot;initial?:KeyInfo;tools?:ReactNode;onClose:()=>void;onSaved:(message:string)=>void;copy:(value:string)=>void}){
  const isDefault=!!initial&&data.settings.defaultKeyId===initial.id;
  const [d,setD]=useState({name:initial?.name||'',enabled:initial?.enabled??true,makeDefault:isDefault,limit:text(initial?.limit),rpm:text(initial?.rpm),tpm:text(initial?.tpm),budget:text(initial?.budget),expires:initial?.expiresAt?localDate(initial.expiresAt):''});
  const set=(patch:Partial<typeof d>)=>setD(x=>({...x,...patch}));
  const listed=useMemo(()=>new Set(data.models.map(m=>m.id)),[data.models]);
  // Models the key was given that the catalog does not list (auto, a chain's name, an upstream ID) stay editable as text.
  const [every,setEvery]=useState(!initial?.models?.length);
  const [chosen,setChosen]=useState<string[]>((initial?.models||[]).filter(id=>listed.has(id)));
  const [extra,setExtra]=useState((initial?.models||[]).filter(id=>!listed.has(id)).join(', '));
  const [busy,setBusy]=useState(false);const [error,setError]=useState('');const [created,setCreated]=useState<KeyInfo|null>(null);const [copied,setCopied]=useState(false);
  const providerName=(id:string)=>data.settings.providers.find(p=>p.id===id)?.name||id;
  const items=useMemo(()=>data.models.map(m=>({id:m.id,group:providerName(m.providerId),note:m.state==='unavailable'?'unavailable now':undefined})),[data.models,data.settings.providers]);
  const extras=extra.split(',').map(x=>x.trim()).filter(Boolean);
  const models=every?[]:[...chosen,...extras.filter(x=>!chosen.includes(x))];
  const valid=d.name.trim().length>0&&(every||models.length>0);
  const today=localDate(Date.now());
  const save=async()=>{
    setBusy(true);setError('');
    try{
      const body={name:d.name.trim(),enabled:d.enabled,limit:d.limit||0,rpm:d.rpm||0,tpm:d.tpm||0,budget:d.budget||0,expiresAt:d.expires?new Date(d.expires+'T23:59:59').getTime():0,models,...(d.makeDefault&&!isDefault?{default:true}:{})};
      if(initial){await api('/admin/keys/update',{id:initial.id,...body});onSaved('Key saved');onClose();}
      else{const r=await api('/admin/keys',body);onSaved('API key created');setCreated(r.key);}
    }catch(e:any){setError(e?.message||'The key could not be saved.');}
    finally{setBusy(false);}
  };
  if(created)return <Dialog title="API key created" icon={<KeyRound size={18}/>} onClose={onClose} wide>
    <p className="muted">Put this key in your client. You can show and copy it again later under Settings, Client keys.</p>
    <div className="key-secret"><code>{created.value}</code><Button variant="primary" onClick={()=>{copy(created.value);setCopied(true);}}>{copied?<Check size={14}/>:<Copy size={14}/>}{copied?'Copied':'Copy key'}</Button></div>
    <div className="dialog-actions"><Button onClick={onClose}>Done</Button></div>
  </Dialog>;
  return <Dialog title={initial?`Edit ${initial.name}`:'Create an API key'} icon={<KeyRound size={18}/>} onClose={onClose} busy={busy} wide>
    <form className="dialog-form key-dialog" onSubmit={e=>{e.preventDefault();if(valid&&!busy)void save();}}>
      <Field label="Name" hint="For you: the client or person this key is for."><input required autoFocus value={d.name} maxLength={80} onChange={e=>set({name:e.target.value})} placeholder="Coding client"/></Field>
      <div className="key-dialog-switches">
        <Toggle checked={d.enabled} onChange={enabled=>set({enabled})} label="Key enabled" detail={d.enabled?'Clients can use it.':'Requests with this key are refused until it is switched on.'}/>
        <Toggle checked={d.makeDefault} disabled={isDefault} onChange={makeDefault=>set({makeDefault})} label="Default key" detail={isDefault?'This is the default key. Choose another key as the default to change it.':'The key Overview offers to copy and that Try a request and the Playground use.'}/>
      </div>
      <h3 className="subhead">Limits</h3>
      <div className="form-grid three">
        <Field label="Concurrent requests" hint="Empty: no limit"><input type="number" min={1} max={64} value={d.limit} placeholder="No limit" onChange={e=>set({limit:e.target.value})}/></Field>
        <Field label="Requests per minute" hint="Empty: no limit"><input type="number" min={1} value={d.rpm} placeholder="No limit" onChange={e=>set({rpm:e.target.value})}/></Field>
        <Field label="Tokens per minute" hint="Empty: no limit"><input type="number" min={1} value={d.tpm} placeholder="No limit" onChange={e=>set({tpm:e.target.value})}/></Field>
        <Field label="Total token budget" hint="The key stops when it is spent. Empty: no budget"><input type="number" min={1} value={d.budget} placeholder="No budget" onChange={e=>set({budget:e.target.value})}/></Field>
        <Field label="Expires" hint="Works until the end of that day. Empty: never"><input type="date" min={today} value={d.expires} onChange={e=>set({expires:e.target.value})}/></Field>
      </div>
      <h3 className="subhead">Models</h3>
      <Toggle checked={every} onChange={setEvery} label="Every model" detail={every?'The key can use any model, chain and auto, including ones added later.':'The key can use only what is ticked or typed below.'}/>
      {!every&&<>
        <ModelChecklist label="models this key may use" items={items} chosen={chosen} onChange={setChosen} empty="No models are listed yet. Refresh the catalog on the Models page, or type the IDs below."/>
        <Field label="Other names" hint="Optional, comma-separated: auto, a chain's name, or a model ID that is not in the list."><input value={extra} onChange={e=>setExtra(e.target.value)} placeholder="auto, my-chain"/></Field>
        {!models.length&&<p className="subtle">Choose at least one model, or switch on "Every model".</p>}
      </>}
      {error&&<p className="update-error" role="alert">{error}</p>}
      {tools&&<><h3 className="subhead">This key</h3><div className="key-tools">{tools}</div></>}
      <div className="dialog-actions"><Button onClick={onClose} disabled={busy}>Cancel</Button><Button type="submit" variant="primary" disabled={busy||!valid}>{initial?'Save changes':'Create key'}</Button></div>
    </form>
  </Dialog>;
}
