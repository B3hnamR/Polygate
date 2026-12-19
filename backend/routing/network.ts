export type RoutePicker=(bytes:Buffer)=>number;
export type Mode='ordered'|'rotate'|'fastest'|'preferred'|'standby';
export type Candidate={available:boolean;excluded:boolean;latency?:number;preferred?:boolean;warp?:boolean;direct?:boolean};

function reference(rows:Candidate[],mode:Mode,cursor:number){
  const valid=rows.map((_,i)=>i).filter(i=>rows[i].available&&!rows[i].excluded);
  if(!valid.length)return -1;
  if(mode==='rotate')return valid[cursor%valid.length];
  if(mode==='standby')return valid.find(i=>rows[i].warp)??valid.find(i=>!rows[i].direct)??valid[0];
  if(mode==='preferred')return valid.find(i=>rows[i].preferred)??valid[0];
  if(mode==='fastest'){
    const unknown=valid.find(i=>rows[i].latency==null);
    return unknown??valid.reduce((best,i)=>rows[i].latency!<rows[best].latency!?i:best);
  }
  return valid[0];
}

// No route IDs, addresses, tokens or provider names cross this boundary.
export function networkIndex(rows:Candidate[],mode:Mode,cursor:number,pick?:RoutePicker){
  if(!pick)return reference(rows,mode,cursor);
  const input=rows.map(({available,excluded,latency,preferred,warp,direct})=>({available,excluded,latency,preferred,warp,direct}));
  const index=pick(Buffer.from(JSON.stringify({mode,cursor,rows:input})));
  if(index===-1&&!rows.some(r=>r.available&&!r.excluded))return index;
  if(!Number.isSafeInteger(index)||index<0||index>=rows.length||
      !rows[index].available||rows[index].excluded){
    throw Error('Invalid network route decision');
  }
  return index;
}
