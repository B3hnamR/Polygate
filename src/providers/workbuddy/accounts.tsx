import {usePoolControls} from '../../pool-controls';
import {useEffect,useState} from 'react';
import {Users,RefreshCw,ExternalLink} from 'lucide-react';
import type {WorkbuddyAccount as BaseAccount} from '../../../backend/providers/workbuddy/accounts';
import {Button,Field,Select} from '../../ui';
import {useConfirm} from '../../confirm';
import {QwenDetails} from '../qwenwork/controls';
import {api} from '../../api';

type WorkbuddyAccount=BaseAccount & {cooldown?:number;selected?:boolean;exceeded?:boolean;issues?:number};
type Entry={time:string;before:number|null;after:number|null;delta:number|null};
type Props={onImported?:()=>void;onChanged?:()=>void;qwen:boolean;onChange:(available:boolean)=>void};
const status=(a:WorkbuddyAccount)=>a.disabled?'Sign in required':a.paused?'Paused':a.exceeded?'Quota exhausted':(a.cooldown||0)>Date.now()?'Cooling down · '+Math.ceil((a.cooldown!-Date.now())/1000)+'s':a.selected?'Selected':a.active?a.active+' running':'Active';
const modes:Record<string,string>={weighted:'Weighted',round_robin:'Round robin',sequential:'Sequential'};
export function WorkbuddyAccounts({onChange,qwen,onImported,onChanged}:Props){
  const [revision,bump]=useState(0);
  const [,tick]=useState(0);
  const [accounts,setAccounts]=useState<WorkbuddyAccount[]|null>(null);
  const [busy,setBusy]=useState(false);
  const [error,setError]=useState('');
  const [notice,setNotice]=useState('');
  const [filter,setFilter]=useState('');
  const [uid,setUid]=useState('');
  const [group,setGroup]=useState('');
  const [remark,setRemark]=useState('');
  const [entries,setEntries]=useState<Entry[]|null>(null);
  const [site,setSite]=useState('intl');
  const [login,setLogin]=useState<{state:string;url:string;timeout?:number}|null>(null);
  const [importing,setImporting]=useState(false);
  const [importText,setImportText]=useState('');
  const {confirm,dialog}=useConfirm();
  const selected=accounts?.find(a=>a.uid===uid);
  const healthTools=usePoolControls(qwen?'qwenwork':'workbuddy',load,onChanged);
  const shown=accounts?.filter(a=>[a.name,a.uid,a.group,a.remark,a.region,status(a)].join(' ').toLowerCase().includes(filter.toLowerCase()));
  const request=(action:string,data:object={},signal?:AbortSignal)=>api(qwen?'/admin/qwenwork/accounts':'/admin/workbuddy/accounts',{action,...data},signal);
  async function load(){
    const result=await request('list');
    setAccounts(result.accounts);return result.accounts.some((a:WorkbuddyAccount)=>!a.paused&&!a.disabled);
  }
  async function run(fn:()=>Promise<void>){
    setBusy(true);setError('');setNotice('');
    try{await fn();}catch(e){setError((e as Error).message);}finally{setBusy(false);}
  }
  useEffect(()=>{void run(load);},[]);
  useEffect(()=>{
    if(!qwen||busy||login)return;
    const controller=new AbortController();
    const timer=setInterval(()=>{if(!document.hidden)void request('list',{},controller.signal).then(r=>{if(!controller.signal.aborted)setAccounts(r.accounts);}).catch(()=>{});},15000);
    return ()=>{clearInterval(timer);controller.abort();};
  },[qwen,busy,login]);
  useEffect(()=>{
    if(!accounts?.some(a=>(a.cooldown||0)>Date.now()))return;
    const timer=setInterval(()=>tick(x=>x+1),1000);
    return ()=>clearInterval(timer);
  },[accounts]);
  useEffect(()=>{
    if(!login)return;
    const controller=new AbortController();
    const until=Date.now()+(login.timeout||300000);
    let timer=setTimeout(poll,3000);
    async function poll(){
      try{
        if(Date.now()>until)throw new Error('Sign-in timed out. Start again.');
        const result=await request('poll',{state:login!.state},controller.signal);
        if(controller.signal.aborted)return;
        if(!result.done){timer=setTimeout(poll,3000);return;}
        setLogin(null);if(onImported)onImported();else onChange(true);
        void run(async()=>{await load();setNotice('Signed in.');});
      }catch(e){if(!controller.signal.aborted){setLogin(null);setError((e as Error).message);}}
    }
    return ()=>{clearTimeout(timer);controller.abort();};
  },[login]);
  function update(a:WorkbuddyAccount,action:string,value?:string){
    void run(async()=>{
      await request(action,{uid:a.uid,value});setEntries(null);
      if(action==='remove')setUid('');
      const available=await load();bump(x=>x+1);
      if(['remove','pause','resume','balance'].includes(action))onChange(available);
      setNotice('Account updated.');
    });
  }
  const now=Date.now();
  const readyCount=accounts?.filter(a=>!a.paused&&!a.disabled&&!a.exceeded&&a.credits!==0&&(a.cooldown||0)<=now).length||0;
  const coolingCount=accounts?.filter(a=>!a.disabled&&(a.paused||(a.cooldown||0)>now)).length||0;
  const zeroOrReauthCount=accounts?.filter(a=>a.disabled||a.exceeded||a.credits===0).length||0;
  return <>
  {dialog}
  {qwen&&accounts&&<section className="section-block wb-health" aria-label="QwenWork account summary">
    <div><small>Accounts</small><strong>{accounts.length}</strong></div>
    <div><small>Ready</small><strong className="green">{readyCount}</strong></div>
    <div><small>Cooling / Paused</small><strong>{coolingCount}</strong></div>
    <div><small>Zero / Re-auth</small><strong>{zeroOrReauthCount}</strong></div>
  </section>}
  <section className="section-block wb-pool">
    <div className="section-top wb-bar"><Users size={18}/><h2>Accounts{accounts?' ('+accounts.length+')':''}</h2><span className="toolbar-spacer"/>
      <Button disabled={busy} onClick={()=>void run(async()=>{
        if(qwen&&accounts?.length){
          const r=await request('refreshAll');
          await load();
          setEntries(null);
          setNotice(r.failed?`Refreshed ${r.refreshed} of ${r.total} accounts (${r.failed} failed).`:`Refreshed ${r.refreshed} accounts.`);
        }else{
          await load();setEntries(null);
        }
      })}><RefreshCw size={15} className={busy?'spin':''}/>{accounts?'Refresh accounts':'Manage accounts'}</Button>
      {!qwen&&<Select aria-label="Sign-in site" value={site} disabled={busy||!!login} onChange={setSite}>
        <option value="intl">Global</option><option value="cn">China</option><option value="workbuddy">WorkBuddy legacy</option>
      </Select>}
      {!qwen&&<Button disabled={busy||!!login} onClick={()=>setImporting(v=>!v)}>Import JSON</Button>}
      {qwen&&<Button disabled={busy||!accounts?.some(a=>!a.selected&&!a.paused&&!a.disabled&&!a.exceeded&&a.credits!==0&&(a.cooldown||0)<=Date.now())} onClick={()=>void run(async()=>{await request('next');await load();setNotice('Next eligible account selected.');})}>Next account</Button>}
      <Button variant="primary" disabled={busy||!!login} onClick={()=>void run(async()=>setLogin(await request('login',{site})))}>Add account</Button>
    </div>
    {login&&<div className="wb-filters"><a href={login.url} target="_blank" rel="noopener noreferrer">Continue in browser <ExternalLink size={14}/></a>
      Waiting for sign-in… <Button onClick={()=>{setLogin(null);void run(async()=>{await request('cancel',{state:login.state});});}}>Cancel</Button></div>}
    {!qwen&&importing&&<form className="wb-editor" onSubmit={e=>{e.preventDefault();if(!importText.trim())return;void run(async()=>{const r=await request('import',{text:importText.trim()});setImportText('');setImporting(false);const available=await load();bump(x=>x+1);if(r.imported||r.updated){if(onImported)onImported();else onChange(available);}setNotice(`Imported ${r.imported} new, updated ${r.updated}${r.skipped?` (${r.skipped} skipped)`:''}.`);});}}>
      <Field label="Import WorkBuddy JSON (auth.json, {accounts:[...]}, or single/array JSON)">
        <textarea rows={4} value={importText} onChange={e=>setImportText(e.target.value)} placeholder='{"auth":{"accessToken":"...","refreshToken":"...","domain":"www.workbuddy.cn"},"account":{"uid":"..."}}' spellCheck={false}/>
      </Field>
      <div className="wb-bar">
        <Button type="submit" variant="primary" disabled={busy||!importText.trim()}>Import</Button>
        <Button type="button" disabled={busy} onClick={()=>{setImporting(false);setImportText('');}}>Cancel</Button>
      </div>
    </form>}
    {error&&<div className="wb-note pg-error" role="alert">{error}</div>}
    {notice&&<div className="wb-note" role="status">{notice}</div>}
    {accounts&&<>
      {healthTools.controls(shown||[])}
      {accounts.length?<div className="wb-filters"><input type="search" aria-label="Filter accounts" placeholder="Search accounts, groups or status" value={filter} onChange={e=>setFilter(e.target.value)}/><small>Pool changes affect all PolyGate clients.</small></div>:<p className="wb-note">No accounts yet. {qwen?'Add an account and authorize in your browser.':'Choose a region and add an account.'}</p>}
      {selected&&<div className="wb-editor">
        <div className="wb-bar"><strong>{selected.name}</strong><small>{uid}</small><span className="toolbar-spacer"/><Button onClick={()=>setUid('')}>Close</Button></div>
        <div className="wb-bar">
          <Field label="Group"><input maxLength={64} value={group} onChange={e=>setGroup(e.target.value)}/></Field>
          <Button disabled={busy||group===selected.group} onClick={()=>update(selected,'group',group)}>Save group</Button>
          <Field label="Note"><input maxLength={256} value={remark} onChange={e=>setRemark(e.target.value)}/></Field>
          <Button disabled={busy||remark===selected.remark} onClick={()=>update(selected,'remark',remark)}>Save note</Button>
        </div>
        <div className="wb-bar"><Button disabled={busy} onClick={()=>void (async()=>{if(await confirm(<>Remove <strong>{selected.name}</strong> and its local credit history from PolyGate?</>,{title:'Remove account',confirm:'Remove account'}))update(selected,'remove');})()}>Remove account</Button>
          <Button disabled={busy||selected.disabled} onClick={()=>update(selected,'balance')}>{qwen?'Refresh quota':'Refresh balance'}</Button>
          {qwen&&<><Button disabled={busy||selected.disabled} onClick={()=>void run(async()=>{
            const {balance}=await request('checkBalance',{uid});bump(x=>x+1);
            setNotice(selected.name+' · '+Object.entries(balance).map(([field,value])=>field+' '+value).join(' · '));
          })}>Check balance</Button>
          <Button disabled={busy||selected.disabled||selected.paused||selected.selected||selected.exceeded||selected.credits===0||(selected.cooldown||0)>Date.now()} onClick={()=>update(selected,'activate')}>Use account</Button>
          <Button disabled={busy} onClick={()=>update(selected,'invalidate')}>Clear model session</Button></>}
          <Button disabled={busy} onClick={()=>void run(async()=>setEntries((await request('history',{uid})).entries))}>Credit history</Button></div>
        {qwen&&<QwenDetails key={uid} uid={uid} revision={revision}/>}
        {entries&&<div className="table-wrap wb-scroll">{entries.length?<table><caption>Last {entries.length} balance changes</caption><thead><tr><th>Time</th><th>Before</th><th>Change</th><th>After</th></tr></thead>
          <tbody>{entries.map((e,i)=><tr key={i}><td>{new Date(e.time).toLocaleString()}</td><td>{e.before??'—'}</td><td>{(e.delta??0)>0?'+':''}{e.delta??'—'}</td><td>{e.after??'—'}</td></tr>)}</tbody></table>:'No credit changes recorded.'}</div>}
      </div>}
      {!!accounts.length&&<div className="table-wrap wb-scroll"><table><thead><tr><th>Account</th><th>{qwen?'Plan':'Region'}</th><th>{qwen?'Remaining quota':'Available credits'}</th><th>Status</th><th>Actions</th></tr></thead>
        <tbody>{healthTools.apply(shown||[]).map(a=><tr key={a.uid}><td>{a.name}<small>{[a.group,a.remark].filter(Boolean).join(' · ')}</small></td><td>{a.region}</td>
          <td>{a.total===-1?'Unlimited':a.credits===null||a.credits<0?'Unknown':a.credits.toLocaleString()}{!!a.total&&a.total>0?' / '+a.total.toLocaleString():''}</td><td>{status(a)}{!!a.issues&&<small>{a.issues} recent errors</small>}</td>
          <td><div className="wb-bar">{qwen&&a.disabled&&<Button disabled={busy||!!login} onClick={()=>void run(async()=>setLogin(await request('login',{uid:a.uid})))}>Sign in</Button>}<Button disabled={busy} onClick={()=>{setUid(a.uid);setGroup(a.group);setRemark(a.remark);setEntries(null);}}>Manage</Button>
            <Button disabled={busy||a.disabled} onClick={()=>update(a,a.paused?'resume':'pause')}>{a.paused?'Resume':'Pause'}</Button></div></td></tr>)}
          {!shown?.length&&<tr><td colSpan={5}>No matching accounts.</td></tr>}</tbody></table></div>}
    </>}
  </section>
  </>;
}

export function PoolScheduling({qwen}:{qwen:boolean}){
  const [previous,setPrevious]=useState('');
  const [strategy,setStrategy]=useState('');
  const [busy,lock]=useState(false);
  const [notice,setNotice]=useState('');
  const [error,warn]=useState('');
  const request=(action:string,data:object={})=>api(qwen?'/admin/qwenwork/accounts':'/admin/workbuddy/accounts',{action,...data});
  async function run(fn:()=>Promise<void>){
    lock(true);warn('');setNotice('');
    try{await fn();}catch(e){warn((e as Error).message);}finally{lock(false);}
  }
  function load(){void run(async()=>{
    const r=await request('schedule');setPrevious(r.strategy);setStrategy(r.strategy);
  });}
  useEffect(load,[]);
  return <section className="section-block">
    <div className="section-top wb-bar"><h2>Account scheduling</h2></div>
    {previous&&<div className="wb-filters">
      <Select aria-label="Account scheduling" value={strategy} onChange={setStrategy} disabled={busy}>
        {Object.entries(qwen?{failover:'Sticky failover',round_robin:'Round robin'}:modes).map(([v,name])=><option key={v} value={v}>{name}</option>)}
      </Select>
      <Button disabled={busy||strategy===previous} onClick={()=>void run(async()=>{
        const r=await request('saveSchedule',{previous,strategy});setPrevious(r.strategy);
        setNotice('Scheduling saved.');
      })}>Save scheduling</Button>
      <small>Applies to all PolyGate clients. {strategy==='weighted'?'Prefer available credits and fewer active requests.':strategy==='round_robin'?'Take turns among eligible accounts.':'Stay on one account while eligible.'}</small>
    </div>}
    {busy&&!previous&&<p className="wb-note">Loading…</p>}
    {error&&<div className="wb-note pg-error" role="alert">{error} <Button onClick={load}>Reload</Button></div>}
    {notice&&<p className="wb-note" role="status">{notice}</p>}
  </section>;
}
