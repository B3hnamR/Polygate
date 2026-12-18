import {useState} from 'react';
import {api} from './api';
import {Button,Select} from './ui';
import {useConfirm} from './confirm';
import {remember,recall} from './workspace';

type Row={id?:string;uid?:string;name?:string;email?:string;enabled?:boolean;paused?:boolean;disabled?:boolean;state?:string;status?:string;
  suspended?:boolean;cooldown?:number;quotaUntil?:number;exceeded?:boolean;credits?:number|null;freebucksBalance?:number|null;dailyRemaining?:number|null;
  theos?:{remaining?:number};quotas?:Record<string,{remaining:number}>;lastUsed?:number;checkedAt?:number;expires?:number;checked?:number;expiresAt?:number|string;ready?:boolean};
const states=['All','Ready','Cooling down','Exhausted','Paused','Needs attention'];
const id=(a:Row)=>a.uid||a.id||'';
const label=(a:Row)=>a.email||a.name||id(a).slice(0,8);
const expiry=(a:Row)=>(typeof a.expiresAt==='string'?Date.parse(a.expiresAt):a.expiresAt||a.expires)||Infinity;
const fbQuota=(a:Row)=>(a.freebucksBalance??0)>0?a.freebucksBalance:(a.dailyRemaining??a.freebucksBalance);
const quota=(a:Row)=>a.credits??fbQuota(a)??a.theos?.remaining??(a.quotas?Object.values(a.quotas).reduce((sum,q)=>sum+q.remaining,0):-1);
export function poolStatus(a:Row){
  const state=(a.state||a.status||'').toLowerCase();
  if(a.disabled||a.suspended||/dead|invalid|expired|unauthorized/.test(state))return 'Needs attention';
  if(a.enabled===false||a.paused||state==='paused')return 'Paused';
  if(a.exceeded||a.credits===0||(a.quotaUntil||0)>Date.now()||/exhaust|quota_limited/.test(state))return 'Exhausted';
  if((a.cooldown||0)>Date.now()||/cooling|cooldown/.test(state))return 'Cooling down';
  if(a.ready===false||/error|degraded|failed/.test(state))return 'Needs attention';
  return 'Ready';
}
export function usePoolControls(provider:string,reload:()=>Promise<unknown>,onChanged?:()=>void){
  const [filter,setFilter]=useState(()=>recall(provider+'-health')||'All');
  const [sort,setSort]=useState(()=>recall(provider+'-sort')||'Default');
  const [selecting,setSelecting]=useState(false);
  const [picked,pick]=useState<string[]>([]);
  const [busy,setBusy]=useState(false);
  const [message,setMessage]=useState('');
  const {confirm,dialog}=useConfirm();
  function apply<T extends Row>(rows:T[]){
    const visible=rows.filter(a=>filter==='All'||poolStatus(a)===filter);
    if(sort==='Quota')visible.sort((a,b)=>quota(b)-quota(a));
    if(sort==='Expiration')visible.sort((a,b)=>expiry(a)-expiry(b));
    if(sort==='Activity')visible.sort((a,b)=>(b.lastUsed||b.checkedAt||b.checked||0)-(a.lastUsed||a.checkedAt||a.checked||0));
    if(sort==='Name')visible.sort((a,b)=>label(a).localeCompare(label(b)));
    return visible;
  }
  function controls(rows:Row[]){
    if(!rows.length&&filter==='All'&&!message)return null;
    const visible=apply(rows);
    const chosen=visible.filter(a=>picked.includes(id(a)));
    async function run(action:string){
      if(action==='remove'&&!await confirm(<><p>Remove these accounts and their local history from PolyGate?</p><ul>{chosen.map(a=><li key={id(a)}>{label(a)} · {id(a).slice(0,8)}</li>)}</ul></>,{title:'Remove '+chosen.length+' accounts',confirm:'Remove selected'}))return;
      setBusy(true);setMessage('');
      const failed:string[]=[];
      try{
        for(const a of chosen){
          try{
            if(provider==='qwenwork'||provider==='workbuddy'){
              await api('/admin/'+provider+'/accounts',{uid:id(a),action:action==='refresh'?'balance':action});
            }else{
              const toggle=action==='pause'||action==='resume';
              const path=toggle?'account':action==='refresh'&&provider!=='zai'?'probe':action;
              await api('/admin/'+provider+'/'+path,{id:id(a),...(toggle?{enabled:action==='resume'}:{})});
            }
          }catch{failed.push(id(a));}
        }
        pick(failed);
        setMessage(failed.length?failed.length+' failed. Review selected accounts.':chosen.length+' updated.');
        await reload();
        onChanged?.();
      }catch{setMessage('Refresh failed. Reload the account list.');}
      finally{setBusy(false);}
    }
    return <div className="pool-controls">{dialog}
      <div className="pool-strip">{states.map(state=><button type="button" key={state} disabled={busy} aria-pressed={filter===state} onClick={()=>{setFilter(state);remember(provider+'-health',state);pick([]);}}>
        {state} <b>{state==='All'?rows.length:rows.filter(a=>poolStatus(a)===state).length}</b></button>)}</div>
      <div className="pool-strip"><Select aria-label="Sort accounts" disabled={busy} value={sort} onChange={v=>{setSort(v);remember(provider+'-sort',v);}}>
        {['Default','Name','Quota',...(rows.some(a=>a.expiresAt||a.expires)?['Expiration']:[]),...(rows.some(a=>a.lastUsed||a.checkedAt||a.checked)?['Activity']:[])].map(v=><option key={v} value={v}>{v==='Default'?'Default order':v}</option>)}
      </Select>
      <Button disabled={busy} onClick={()=>{setSelecting(!selecting);pick([]);}}>{selecting?'Done':'Select accounts'}</Button>
      <span className="subtle" role="status">{busy?'Updating…':message}</span></div>
      {selecting&&<><div className="pool-strip"><Button disabled={busy} onClick={()=>pick(chosen.length===visible.length?[]:visible.map(id))}>{chosen.length===visible.length?'Clear selection':'Select all'}</Button>
      {['refresh','pause','resume','remove'].map(action=><Button key={action} disabled={busy||!chosen.length} onClick={()=>void run(action)}>{action==='refresh'?'Refresh quota':action[0].toUpperCase()+action.slice(1)} ({chosen.length})</Button>)}</div>
      <div className="pool-choices">{visible.map(a=><label key={id(a)}><input type="checkbox" disabled={busy} checked={picked.includes(id(a))} onChange={e=>pick(e.target.checked?[...picked,id(a)]:picked.filter(k=>k!==id(a)))}/> {label(a)} · {poolStatus(a)}</label>)}</div></>}
      {!visible.length&&rows.length>0&&<small>No accounts match this status.</small>}
    </div>;
  }
  return {apply,controls};
}
