import {useEffect,useState} from 'react';
import {Loader2,ShieldCheck,Sparkles} from 'lucide-react';
import {Button,Field,Select} from './ui';
import {api} from './api';
import type {SignupJob} from '../backend/qwenwork-generator';

type BrowserStatus={available:boolean;canInstall:boolean;install:{running:boolean;ok:boolean;error:string}};
const sources=[['direct','Direct connection'],['pool','Verified proxy pool'],['psiphon','Psiphon'],['surfshark','Surfshark'],['pin','Pinned proxy']] as const;

export function QwenSignup({onAdded}:{onAdded:()=>void}){
  const [browser,setBrowser]=useState<BrowserStatus|null>(null);
  const [job,setJob]=useState<SignupJob|null>(null);
  const [source,setSource]=useState('direct');
  const [proxy,setProxy]=useState('');
  const [email,setEmail]=useState('');
  const [password,setPassword]=useState('');
  const [minutes,setMinutes]=useState(15);
  const [busy,setBusy]=useState(false);
  const [error,setError]=useState('');
  const running=!!job&&(job.state==='starting'||job.state==='waiting');

  async function load(){
    try{
      const [b,s]=await Promise.all([api('/admin/browser'),api('/admin/qwenwork/signup')]);
      setBrowser(b);
      const next=s.job as SignupJob|null;
      setJob(old=>{
        if(next?.state==='complete'&&old&&old.id===next.id&&old.state!=='complete')onAdded();
        return next;
      });
      setError('');
    }catch(e){setError((e as Error).message);}
  }
  useEffect(()=>{
    void load();
    const timer=setInterval(()=>{if(!document.hidden)void load();},running?2000:10000);
    return ()=>clearInterval(timer);
  },[running]);

  async function run(fn:()=>Promise<void>){
    setBusy(true);setError('');
    try{await fn();}catch(e){setError((e as Error).message);}finally{setBusy(false);}
  }
  function start(){
    void run(async()=>{
      const r=await api('/admin/qwenwork/signup',{action:'start',source,proxy:source==='pin'?proxy:'',email,password,timeoutMinutes:minutes});
      setJob(r.job);setPassword('');
    });
  }
  function cancel(){
    void run(async()=>{await api('/admin/qwenwork/signup',{action:'cancel'});await load();});
  }
  function install(){
    void run(async()=>{await api('/admin/browser/install',{});await load();});
  }

  return <section className="section-block qw-signup">
    <div className="section-top wb-bar"><Sparkles size={18}/><h2>Generate account</h2><span className="toolbar-spacer"/>
      {running&&<Button disabled={busy} onClick={cancel}>Cancel signup</Button>}
    </div>
    <p className="wb-note">Opens a private browser window with a fresh fingerprint through the chosen exit. You complete the sign-up and any captcha; PolyGate enters the emailed verification code and adds the account to the pool automatically.</p>
    {browser&&!browser.available&&<div className="wb-filters">
      <ShieldCheck size={16}/>
      <span>{browser.install.running?'Installing Chromium…':'Chromium is required for the signup window.'}</span>
      {browser.canInstall&&<Button disabled={busy||browser.install.running} onClick={install}>{browser.install.running?<Loader2 size={14} className="spin"/>:null}Install Chromium</Button>}
      {!browser.canInstall&&<small>This build cannot download Chromium automatically. Prepare it from the Z.ai Doctor page.</small>}
    </div>}
    {browser?.install.error&&<p className="wb-note pg-error" role="alert">{browser.install.error}</p>}
    {!running&&<div className="wb-filters qw-signup-form">
      <Field label="Exit for signup"><Select aria-label="Signup exit" value={source} disabled={busy} onChange={setSource}>
        {sources.map(([value,label])=><option key={value} value={value}>{label}</option>)}
      </Select></Field>
      {source==='pin'&&<Field label="Proxy URL"><input aria-label="Pinned proxy" placeholder="socks5://host:port" value={proxy} disabled={busy} onChange={e=>setProxy(e.target.value)}/></Field>}
      <Field label="Email (optional)" hint="Used to prefill the form and fetch the verification code from your Z.ai mail inbox."><input type="email" aria-label="Signup email" placeholder="you@your-domain.com" value={email} disabled={busy} onChange={e=>setEmail(e.target.value)}/></Field>
      <Field label="Password (optional)" hint="Only prefilled in the window; never stored or logged."><input type="password" aria-label="Signup password" autoComplete="new-password" value={password} disabled={busy} onChange={e=>setPassword(e.target.value)}/></Field>
      <Field label="Timeout (minutes)"><input type="number" aria-label="Signup timeout" min={1} max={30} value={minutes} disabled={busy} onChange={e=>setMinutes(e.target.valueAsNumber||15)}/></Field>
      <Button variant="primary" disabled={busy||!browser?.available||(source==='pin'&&!proxy.trim())} onClick={start}>Start signup</Button>
    </div>}
    {job&&<div className="wb-filters qw-signup-job" role="status">
      <strong>{job.state==='complete'?'Account added':job.state==='failed'?'Signup failed':job.state==='cancelled'?'Signup cancelled':job.state==='waiting'?'Waiting for you to finish in the browser window':'Starting…'}</strong>
      <small>{job.exitLabel} · {job.message}</small>
      {running&&<Loader2 size={14} className="spin"/>}
      {!!job.logs.length&&<details><summary>Signup log ({job.logs.length})</summary><pre className="qw-signup-log">{job.logs.slice(-30).join('\n')}</pre></details>}
    </div>}
    {error&&<div className="wb-note pg-error" role="alert">{error} <Button onClick={()=>void load()}>Reload</Button></div>}
  </section>;
}
