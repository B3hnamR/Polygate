import {transform,type ProviderBridge} from '../providers/native-transform';

type Query=
 | {kind:'status';now:number;models:[string,number][];routes:[boolean,number][];servers:string[]}
 | {kind:'models';rows:[string,string,number,number][];enabled:string[];state:string|null;provider:string|null;limit:number}
 | {kind:'route';rows:[string,string][];selected:string}
 | {kind:'logs';now:number;minutes:number;limit:number};

const bound=(n:number,fallback:number,max:number)=>Math.max(1,Math.min(max,n||fallback));
const invalid=()=>Error('Invalid native MCP built-in tool result.');

function reference(q:Query):any{
  switch(q.kind){
    case 'status':{
      const count=(state:string)=>q.models.filter(([s])=>s===state).length;
      return {models:{available:count('available'),resting:q.models.filter(([,end])=>end>q.now).length,
        unchecked:count('unchecked'),unavailable:count('unavailable')},
        enabled:q.routes.filter(([on])=>on).length,paused:q.routes.filter(([on,end])=>on&&end>q.now).length,
        ready:q.servers.filter(s=>s==='ready').length};
    }
    case 'models':{
      const enabled=new Set(q.enabled);
      return q.rows.flatMap(([id,health],i)=>enabled.has(id)&&(!q.state||health===q.state)&&(!q.provider||id===q.provider)?[i]:[])
        .sort((a,b)=>q.rows[a][2]-q.rows[b][2]||q.rows[b][3]-q.rows[a][3]).slice(0,bound(q.limit,100,500));
    }
    case 'route':{
      const index=q.rows.findIndex(([id,name])=>id===q.selected||name.toLowerCase()===q.selected.toLowerCase());
      return index<0?null:index;
    }
    case 'logs':return {from:Math.ceil(q.now-bound(q.minutes,60,10080)*60000),limit:Math.floor(bound(q.limit,30,100))};
  }
}

export function projectBuiltin(query:Query,bridge?:ProviderBridge){
  if(!bridge)return reference(query);
  const r=transform({op:'builtin',query},bridge,invalid);
  const count=(n:number,max:number)=>Number.isSafeInteger(n)&&n>=0&&n<=max;
  switch(query.kind){
    case 'status':
      if(!['available','resting','unchecked','unavailable'].every(k=>count(r?.models?.[k],query.models.length))
        ||!count(r.enabled,query.routes.length)||!count(r.paused,r.enabled)||!count(r.ready,query.servers.length))throw invalid();
      break;
    case 'models':{
      const enabled=new Set(query.enabled);
      if(!Array.isArray(r)||r.length>500||new Set(r).size!==r.length||
        r.some(i=>!count(i,query.rows.length-1)||!enabled.has(query.rows[i][0])))throw invalid();
      break;
    }
    case 'route':
      if(r!==null&&(!count(r,query.rows.length-1)||(query.rows[r][0]!==query.selected&&
        query.rows[r][1].toLowerCase()!==query.selected.toLowerCase())))throw invalid();
      break;
    case 'logs':
      if(!Number.isSafeInteger(r?.from)||!count(r.limit,100)||!r.limit||r.from>query.now||r.from<query.now-10080*60000)throw invalid();
  }
  return r;
}
