import {useEffect, useRef, useState} from 'react';
import {ArrowRight, Check, Search, Keyboard} from 'lucide-react';
import {Dialog} from './pages/mcp';
import {Button, Select, type Snapshot} from './ui';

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
  'Desktop app':'close tray window startup start with Windows minimized login', Limits:'concurrency queue timeout requests',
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
    ...(desktop?[['Provider workspaces in fixed order','Ctrl + 1–5'],['Switch compact view','Ctrl + Shift + M'],['Pause or resume in compact view','Ctrl + P']]:[])
  ];
  return <Dialog title="Keyboard shortcuts" icon={<Keyboard size={18}/>} onClose={close}>
    <dl className="shortcut-list">{shortcuts.map(([name,keys])=><div key={name}><dt>{name}</dt><dd><kbd>{keys}</kbd></dd></div>)}</dl>
  </Dialog>;
}

export function Setup({data,go,finish,perform,pending,base,apiKey,copy,connect}:{connect:(model:string)=>void;
  data:Snapshot;go:(page:'Models'|'Providers'|'Playground'|'Settings'|'Z.ai'|'DeepAI'|'WorkBuddy'|'QwenWork'|'Freebuff')=>void;finish:()=>void;
  perform:(name:string,path:string,body:unknown,success:string)=>Promise<any>;
  pending:string;base:string;apiKey:string;copy:(value:string)=>void;
}){
  const [picked,setPicked]=useState(()=>recall('setup-provider'));
  const [choice,setChoice]=useState('');
  const [verified,setVerified]=useState(()=>recall('setup-tested'));
  const [feedback,setFeedback]=useState('');
  const [review,setReview]=useState<number|null>(null);
  const providers=data.settings.providers;
  const provider=providers.find(p=>p.id===picked)||providers.find(p=>p.enabled)||providers[0];
  const models=data.models.filter(m=>m.providerId===provider?.id);
  const model=models.find(m=>m.id===choice)||models.find(m=>m.state==='available')||models[0];
  const tested=!!model&&(verified===model.id||data.logs.some(l=>l.model===model.id&&l.status>=200&&l.status<300));
  const progress=!provider?.enabled?0:!model?1:!tested?2:3;
  const index=Math.min(review??progress,progress);
  const steps=['Choose a provider','Test a model','Connect your client'];
  const stage=(i:number)=>i===0?0:i===1?2:3;
  const needsSetup=provider&&(['zai','deepai','workbuddy','qwenwork','freebuff'].includes(provider.kind)||provider.id==='nexamodel'&&!provider.apiKey);
  async function advance(){
    setFeedback('');
    try{
      if(index===0&&!provider.enabled)await perform('provider','/admin/providers',{...provider,enabled:true},'Provider enabled');
      if(index===1){
        await perform('discover','/admin/discover',{providerId:provider.id},'Model catalog refreshed');

      }
      if(index===2){
        const result=await perform('probe:'+model.id,'/admin/probe',{id:model.id},'Model checked');
        if(result.state!=='available'){setFeedback(result.summary||'No answer. Choose another model and try again.');return;}
        setVerified(model.id);remember('setup-tested',model.id);
      }
      setReview(index===0&&model?2:index+1);
    }catch(e){setFeedback(e instanceof Error?e.message:'Setup could not continue. Try again.');}
  }
  return <section className="setup-guide" aria-label="First steps">
    <div className="setup-title"><h2>Welcome to Polygate</h2><button className="text-button" onClick={finish}>Skip setup</button></div>
    <ol>{steps.map((step,i)=><li key={step} aria-current={i===Math.max(0,index-1)?'step':undefined}>
      <button disabled={stage(i)>progress||!!pending} onClick={()=>{setReview(stage(i));setFeedback('');}}>
        <span>{i<Math.max(0,progress-1)?<Check size={15} aria-label="Done"/>:i+1}</span>{step}
      </button></li>)}</ol>
    <div className="setup-next">
      {index===0&&<>
        <Select aria-label="Setup provider" disabled={!!pending} value={provider?.id||''} onChange={v=>{
          setPicked(v);remember('setup-provider',v);setChoice('');setFeedback('');setReview(0);
        }}>{providers.map(p=><option key={p.id} value={p.id}>{p.name}</option>)}</Select>
        <button className="text-button" onClick={()=>go('Providers')}>Browse providers</button>
        {provider&&<Button variant="primary" disabled={!!pending} onClick={()=>!provider.enabled&&needsSetup?go(provider.kind==='zai'?'Z.ai':provider.kind==='deepai'?'DeepAI':provider.kind==='qwenwork'?'QwenWork':provider.kind==='workbuddy'?'WorkBuddy':provider.kind==='freebuff'?'Freebuff':'Providers'):void advance()}>
          {provider.enabled?'Continue':needsSetup?'Configure provider':'Enable provider'}<ArrowRight size={15}/></Button>}
      </>}
      {index===1&&<><p>Load the models offered by {provider.name}.</p>
        <Button onClick={()=>go('Providers')}>Provider settings</Button>
        <Button variant="primary" disabled={!!pending} onClick={()=>void advance()}>{pending?'Discovering…':'Discover models'}</Button></>}
      {index===2&&<><Select aria-label="Test model" value={model.id} disabled={!!pending} onChange={v=>{setChoice(v);setFeedback('');}}>
        {models.map(m=><option key={m.id} value={m.id}>{m.name}</option>)}</Select>
        <p>This sends a small request and may use credits.</p>
        <Button variant="primary" disabled={!!pending||!data.settings.enabled} onClick={()=>void advance()}>{pending?'Testing…':'Send test'}</Button>
        {!data.settings.enabled&&<p>Resume the gateway to run the test.</p>}</>}
      {index===3&&<><Button onClick={()=>connect(model.id)}>Client configuration</Button>
        <Button onClick={()=>copy(base)}>Copy base URL</Button>
        {apiKey?<Button onClick={()=>copy(apiKey)}>Copy API key</Button>:<Button onClick={()=>go('Settings')}>Create a client key</Button>}
        <Button onClick={()=>copy(model.id)}>Copy model ID</Button>
        <Button variant="primary" disabled={!apiKey} onClick={finish}>I connected my client</Button></>}
      {index===1&&review===2&&!model&&!feedback&&<p role="alert">No models found yet. Check the provider settings and try again.</p>}
      {feedback&&<p role="alert">{feedback}</p>}
    </div>
  </section>;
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
