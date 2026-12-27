import {useState} from 'react';
import {Code2} from 'lucide-react';
import {Dialog} from '../pages/mcp';
import {Button,Field,Select,type Snapshot} from '../ui';

const formats=['Claude Code','Cursor / OpenAI','OpenCode','Codex','cURL'];
export function clientConfig(client:string,shell:string,base:string,key:string,model:string){
  const cmd=shell==='CMD',ps=shell==='PowerShell';
  const json=(value:unknown)=>JSON.stringify(value,null,2);
  const root=base.replace(/\/v1\/?$/,'');
  const env=(name:string,value:string)=>{
    if(cmd){
      if(/["%!\r\n]/.test(value))throw Error('Use PowerShell for this value.');
      return 'set "'+name+'='+value+'"';
    }
    return (ps?'$env:':'export ')+name+"='"+value.replaceAll("'",ps?"''":"'\\''")+"'";
  };
  if(client==='Claude Code')return {help:'Run in a terminal with Claude Code installed.',config:[env('ANTHROPIC_BASE_URL',root),env('ANTHROPIC_AUTH_TOKEN',key),env('ANTHROPIC_MODEL',model),'claude'].join('\n')};
  if(client==='Cursor / OpenAI')return {help:'Enter these values in an OpenAI-compatible client. Remote clients need a reachable gateway URL.',config:json({baseURL:base,apiKey:key,model})};
  if(client==='OpenCode')return {help:'Merge into opencode.jsonc, then set the key in your terminal before starting OpenCode.',config:json({model:'polygate/local',providers:{polygate:{env:['POLYGATE_API_KEY'],package:'@ai-sdk/openai-compatible',settings:{baseURL:base,apiKey:'{env:POLYGATE_API_KEY}'},models:{local:{modelID:model}}}}}),command:env('POLYGATE_API_KEY',key)};
  if(client==='Codex')return {help:'Merge into ~/.codex/config.toml. Set the key in your terminal before starting Codex.',config:'model = '+json(model)+'\nmodel_provider = "polygate"\n\n[model_providers.polygate]\nname = "PolyGate"\nbase_url = '+json(base)+'\nenv_key = "POLYGATE_API_KEY"\nwire_api = "responses"',command:env('POLYGATE_API_KEY',key)};
  const url=base+'/chat/completions';
  const body=JSON.stringify({model,messages:[{role:'user',content:'Hello'}],max_tokens:16});
  const args=[url,'-H','Authorization: Bearer '+key,'-H','Content-Type: application/json','--data-binary',body];
  if(cmd&&args.some(v=>/[%!\r\n]|[&|<>^]/.test(v)))throw Error('Use PowerShell for this value.');
  return {help:'Run with curl installed. This sends a short request.',config:(ps?'curl.exe':'curl')+' '+args.map(v=>cmd?'"'+v.replaceAll('"','\\"')+'"':"'"+v.replaceAll("'",ps?"''":"'\\''")+"'").join(' ')};
}

export function ClientConnect({data,base,initial,defaultKey,close,copy}:{data:Snapshot;base:string;initial:string;defaultKey?:string;close:()=>void;copy:(v:string)=>Promise<void>}){
  const [client,setClient]=useState(formats[0]);
  const [shell,setShell]=useState(navigator.platform.startsWith('Win')?'PowerShell':'macOS / Linux');
  const [keyId,setKey]=useState(defaultKey);
  const [choice,choose]=useState(initial);
  const [busy,setBusy]=useState(false);
  const [result,setResult]=useState('');
  const keys=data.settings.keys.filter(k=>k.enabled&&k.value&&(!k.expiresAt||k.expiresAt>Date.now())&&(!k.budget||(k.used||0)<k.budget));
  const key=keys.find(k=>k.id===keyId);
  const enabled=new Set(data.settings.providers.filter(p=>p.enabled).map(p=>p.id));
  const models=data.models.filter(m=>enabled.has(m.providerId)&&(!key?.models?.length||key.models.some(g=>g===m.id||g===m.upstreamId&&key.modelGrantKinds?.[g]!=='qualified')));
  const model=models.find(m=>m.id===choice)?.id||models[0]?.id||(!key?.models?.length?'auto':'');
  function generate(secret:string){
    try{return clientConfig(client,shell,base,secret,model);}
    catch{return {help:'Choose a different shell for this configuration.',config:'',command:''};}
  }
  const preview=generate('••••••••');
  async function test(){
    if(!key)return;
    setBusy(true);setResult('');
    try{
      const payload={model,max_tokens:16,messages:[{role:'user',content:'Reply OK'}]};
      const endpoint=client==='Claude Code'?'messages':client==='Codex'?'responses':'chat/completions';
      const response=await fetch(base+'/'+endpoint,{method:'POST',headers:{'content-type':'application/json',authorization:'Bearer '+key.value,'anthropic-version':'2023-06-01'},body:JSON.stringify(client==='Codex'?{model,input:'Reply OK',max_output_tokens:16}:payload),signal:AbortSignal.timeout(45000)});
      const body=await response.json().catch(()=>null);
      setResult(response.ok&&body&&!body.error&&body.status!=='failed'?'Gateway accepted the test request.':response.status===401?'Check the selected key.':response.status===403?'Check model permissions.':'Test failed (HTTP '+response.status+'). See Requests for details.');
    }catch{setResult('Gateway unavailable or timed out. Check the route.');}
    finally{setBusy(false);}
  }
  return <Dialog title="Connect your client" icon={<Code2 size={18}/>} onClose={close} wide>
    <div className="client-config" onChange={()=>setResult('')}>
      <div className="client-actions">{formats.map(c=><Button key={c} variant={client===c?'primary':'secondary'} disabled={busy} onClick={()=>{setResult('');setClient(c);}}>{c}</Button>)}</div>
      <Field label="Model"><Select disabled={busy} aria-label="Client model" value={model} onChange={v=>{choose(v);setResult('');}}>{!models.length&&<option value={model}>{model||'No permitted models'}</option>}{models.map(m=><option key={m.id} value={m.id}>{m.id}</option>)}</Select></Field>
      <div className="client-actions"><Select aria-label="Client key" disabled={busy} value={keyId||''} onChange={v=>{setKey(v);setResult('');}}>{!key&&<option value="">Select a usable client key</option>}{keys.map(k=><option key={k.id} value={k.id}>{k.name}</option>)}</Select>
      {client!==formats[1]&&<Select aria-label="Terminal" value={shell} onChange={setShell}>{['PowerShell','CMD','macOS / Linux'].map(s=><option key={s} value={s}>{s}</option>)}</Select>}</div>
      <p>{preview.help}</p>
      <pre>{preview.config}{preview.command&&'\n\n'+preview.command}</pre>
      <small>Copied credentials are unmasked. Keep them private. Testing may use credits.</small>
      <div className="client-actions"><Button variant="primary" disabled={!key||!model||!preview.config} onClick={()=>{const v=generate(key!.value);if(v.config)void copy(v.config);else setResult(v.help);}}>Copy configuration</Button>
      {preview.command&&<Button disabled={!key} onClick={()=>{const v=generate(key!.value);if(v.command)void copy(v.command);else setResult(v.help);}}>Copy key command</Button>}
      <Button disabled={busy||!key||!model} onClick={()=>void test()}>{busy?'Testing…':'Test connection'}</Button></div>
      <span role="status">{result}</span>
    </div>
  </Dialog>;
}
