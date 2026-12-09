import {useEffect,useRef,useState} from 'react';
import {Loader2,Plus,RefreshCw,Server} from 'lucide-react';
import {api} from './api';
import {Dialog} from './mcp';
import {ModelChecklist} from './model-pick';
import {Button,Field,Select,Toggle,type Snapshot} from './ui';
import type {Provider} from '../backend/types';

const MASK='••••••••';
const slugify=(x:string)=>x.toLowerCase().replace(/[^a-z0-9]+/g,'-').replace(/^-+|-+$/g,'').slice(0,24);
const ids=(text:string)=>text.split(',').map(x=>x.trim()).filter(Boolean);
const validUrl=(x:string)=>/^https?:\/\/\S+$/i.test(x.trim());

// Which of the server's models to show. "Every model" follows the server's list, new models included; otherwise the server is asked
// for its list and only the ticked models are shown. A model left out stays in this list, so it can be ticked again later.
type Choice={every:boolean;chosen:string[]};
function ModelChoice({choice,onChange,detect,ready,auto}:{choice:Choice;onChange:(c:Choice)=>void;detect:()=>Promise<string[]>;ready:boolean;auto?:boolean}){
  const [found,setFound]=useState<string[]|null>(null);const [busy,setBusy]=useState(false);const [error,setError]=useState('');
  const latest=useRef(choice);latest.current=choice;const run=useRef(0);
  const read=async(first:boolean)=>{
    const mine=++run.current;setBusy(true);setError('');
    try{
      const list=await detect();if(mine!==run.current)return;setFound(list);
      // The first list read for a new provider starts with everything ticked: the user takes out what they do not want.
      if(first&&!latest.current.chosen.length)onChange({...latest.current,chosen:list});
    }catch(e:any){if(mine===run.current)setError(e?.message||'The model list could not be read.');}
    finally{if(mine===run.current)setBusy(false);}
  };
  // Editing a provider that already has a choice: its list is read at once, so the models left out are there to add back.
  useEffect(()=>{if(auto&&!choice.every&&ready)void read(false);},[]);
  const items=[...new Set([...(found||[]),...choice.chosen])].map(id=>({id,note:found&&!found.includes(id)?'not listed by the server now':undefined}));
  return <div className="model-choice">
    <Toggle checked={choice.every} onChange={every=>{onChange({...choice,every});if(!every&&!found&&ready)void read(true);}} label="Show every model this server lists" detail={choice.every?'New models appear by themselves when the catalog is refreshed.':'Only the models ticked below are shown. A model you leave out can be ticked again later.'}/>
    {!choice.every&&<>
      <div className="model-choice-bar"><Button disabled={busy||!ready} onClick={()=>void read(!found)}>{busy?<Loader2 size={14} className="spin"/>:<RefreshCw size={14}/>}{found?'Read the list again':'Detect models'}</Button>{!ready&&<span className="subtle">Enter the server address first.</span>}{busy&&<span className="subtle" role="status">Asking the server for its models…</span>}</div>
      {error&&<p className="update-error" role="alert">{error}</p>}
      <ModelChecklist label="models of this provider" items={items} chosen={choice.chosen} onChange={chosen=>onChange({...choice,chosen})} empty={busy?'':'Press Detect models to list what the server offers.'}/>
      {!!found&&!choice.chosen.length&&<p className="subtle">Tick at least one model, or switch on "Show every model".</p>}
    </>}
  </div>;
}

// Adds a provider in a dialog: its details, then (for a compatible API) which of its models to show.
export function ProviderAddDialog({data,onClose,onSave}:{data:Snapshot;onClose:()=>void;onSave:(body:Record<string,unknown>)=>Promise<boolean>}){
  const [form,setForm]=useState({name:'',kind:'openai',baseUrl:'',apiKey:'',models:'',idPrefix:'',routeId:'direct'});
  const [choice,setChoice]=useState<Choice>({every:true,chosen:[]});const [busy,setBusy]=useState(false);
  const set=(patch:Partial<typeof form>)=>setForm(f=>({...f,...patch}));
  const kilo=form.kind==='kilo',openai=form.kind==='openai';
  const prefix=form.idPrefix.trim()||slugify(form.name);
  const routes=data.settings.routes.filter(r=>r.enabled&&r.id!=='direct');const hasDirect=data.settings.routes.some(r=>r.id==='direct'&&r.enabled);
  const prefixOk=!form.idPrefix||/^[a-z0-9][a-z0-9-]*$/.test(form.idPrefix);
  const needModels=form.kind==='opencode'&&!ids(form.models).length;
  const valid=kilo||(form.name.trim().length>0&&validUrl(form.baseUrl)&&prefixOk&&!needModels&&(!openai||choice.every||choice.chosen.length>0));
  const save=async()=>{
    setBusy(true);
    try{
      const ok=await onSave({...form,name:form.name.trim(),baseUrl:form.baseUrl.trim(),idPrefix:kilo?undefined:form.idPrefix.trim()||undefined,routeId:kilo?'':form.routeId,models:ids(form.models),selected:openai&&!choice.every?choice.chosen:[]});
      if(ok)onClose();
    }finally{setBusy(false);}
  };
  return <Dialog title="Add a provider" icon={<Plus size={18}/>} onClose={onClose} busy={busy} wide>
    <form className="dialog-form" onSubmit={e=>{e.preventDefault();if(valid&&!busy)void save();}}>
      <div className="form-grid">
        <Field label="Name"><input required={!kilo} autoFocus value={form.name} maxLength={80} onChange={e=>set({name:e.target.value})} placeholder={kilo?'Kilo Free':'My compatible endpoint'}/></Field>
        <Field label="Provider type"><Select value={form.kind} onChange={v=>set({kind:v})}><option value="openai">OpenAI-compatible API</option><option value="opencode">Real OpenCode server (v1 REST)</option>{!data.settings.providers.some(p=>p.kind==='kilo')&&<option value="kilo">Kilo free models</option>}</Select></Field>
        {!kilo&&<>
          <Field label="Model prefix" hint={prefixOk?`Models appear as ${prefix||'name'}/model-name. You can pick your own.`:'Lowercase letters, numbers and dashes only.'}><input value={form.idPrefix} maxLength={30} onChange={e=>set({idPrefix:e.target.value.toLowerCase()})} placeholder={slugify(form.name)||'my-server'} aria-invalid={!prefixOk}/></Field>
          <Field label="Network route" hint="A server of your own is usually reached directly."><Select value={form.routeId} onChange={v=>set({routeId:v})}>{hasDirect&&<option value="direct">Direct (this computer)</option>}<option value="">The route in use</option>{routes.map(r=><option key={r.id} value={r.id}>{r.name}</option>)}</Select></Field>
        </>}
      </div>
      {!kilo&&<Field label="Base URL" hint="Include /v1 for compatible APIs. Use the server root for OpenCode. http:// works for servers of your own."><input required type="url" value={form.baseUrl} onChange={e=>set({baseUrl:e.target.value})} placeholder="http://127.0.0.1:4096/v1"/></Field>}
      <Field label={form.kind==='opencode'?'Server password (optional)':'API key (optional)'} hint={kilo?'Not needed. Kilo limits anonymous use per network address; a free Kilo key lifts that.':undefined}><input type="password" autoComplete="off" value={form.apiKey} onChange={e=>set({apiKey:e.target.value})}/></Field>
      {openai&&<ModelChoice choice={choice} onChange={setChoice} ready={validUrl(form.baseUrl)} detect={async()=>(await api('/admin/providers/detect',{kind:form.kind,baseUrl:form.baseUrl.trim(),apiKey:form.apiKey,routeId:form.routeId})).models}/>}
      {!kilo&&<Field label={openai?'Extra model IDs':'Model IDs'} hint={openai?'Optional, comma-separated: models the server accepts but does not list.':'Required, comma-separated provider/model IDs: an OpenCode server does not list its models.'}><input value={form.models} onChange={e=>set({models:e.target.value})} placeholder={openai?'None':'anthropic/claude-sonnet-4, openai/gpt-5'}/></Field>}
      <div className="dialog-actions"><Button onClick={onClose} disabled={busy}>Cancel</Button><Button type="submit" variant="primary" disabled={busy||!valid}>Add provider</Button></div>
    </form>
  </Dialog>;
}

// Edits a provider that is not built in: its name, address, key and which models it shows. The text before the slash in its model names
// (the id) is fixed once it exists, because chains and client settings refer to those names.
export function ProviderEditDialog({provider:p,onClose,onSave}:{provider:Provider;onClose:()=>void;onSave:(changes:{name:string;baseUrl:string;apiKey:string;models:string[];selected:string[]},reload:boolean)=>Promise<boolean>}){
  const [name,setName]=useState(p.name);const [baseUrl,setBaseUrl]=useState(p.baseUrl);const [apiKey,setApiKey]=useState(p.apiKey);const [models,setModels]=useState(p.models.join(', '));const [busy,setBusy]=useState(false);
  const [choice,setChoice]=useState<Choice>({every:!p.selected?.length,chosen:p.selected||[]});
  const opencode=p.kind==='opencode',openai=p.kind==='openai';
  const sameServer=(()=>{try{return new URL(baseUrl).origin===new URL(p.baseUrl).origin;}catch{return baseUrl===p.baseUrl;}})();
  // The saved key is never sent to another server: when the address moves, the key has to be typed again.
  const needKey=!!p.apiKey&&apiKey===MASK&&!sameServer;
  const list=ids(models);const selected=openai&&!choice.every?choice.chosen:[];
  const valid=name.trim().length>0&&validUrl(baseUrl)&&!needKey&&(!openai||choice.every||choice.chosen.length>0);
  const changed=baseUrl.trim()!==p.baseUrl||apiKey!==p.apiKey||list.join(',')!==p.models.join(',')||selected.join(',')!==(p.selected||[]).join(',');
  const save=async()=>{setBusy(true);try{if(await onSave({name:name.trim(),baseUrl:baseUrl.trim(),apiKey,models:list,selected},changed))onClose();}finally{setBusy(false);}};
  return <Dialog title={`Edit ${p.name}`} icon={<Server size={18}/>} onClose={onClose} busy={busy} wide>
    <div className="form-grid">
      <Field label="Name"><input value={name} maxLength={80} onChange={e=>setName(e.target.value)}/></Field>
      <Field label="Model prefix" hint="Fixed: your chains and clients use these names. To change it, add the provider again."><input value={p.id} readOnly disabled/></Field>
    </div>
    <Field label="Base URL" hint="Include /v1 for compatible APIs. Use the server root for OpenCode."><input type="url" value={baseUrl} onChange={e=>setBaseUrl(e.target.value)}/></Field>
    <Field label={opencode?'Server password':'API key'} hint={needKey?'You changed the server address, so type the key again. The saved one is not sent to a new server.':p.apiKey?'A key is saved. Leave the dots to keep it, or type a new one.':'Optional.'}><input type="password" autoComplete="off" value={apiKey} onChange={e=>setApiKey(e.target.value)} onFocus={e=>{if(apiKey===MASK)e.currentTarget.select();}}/></Field>
    {openai&&<ModelChoice auto choice={choice} onChange={setChoice} ready={validUrl(baseUrl)&&!needKey} detect={async()=>(await api('/admin/providers/detect',{id:p.id,kind:p.kind,baseUrl:baseUrl.trim(),apiKey})).models}/>}
    <Field label={openai?'Extra model IDs':'Model IDs'} hint={openai?'Optional, comma-separated: models the server accepts but does not list.':'Comma-separated provider/model IDs.'}><input value={models} onChange={e=>setModels(e.target.value)} placeholder={openai?'None':''}/></Field>
    <div className="dialog-actions"><Button onClick={onClose} disabled={busy}>Cancel</Button><Button variant="primary" disabled={busy||!valid} onClick={save}>Save changes</Button></div>
  </Dialog>;
}
