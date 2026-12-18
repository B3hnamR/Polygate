import {decision} from '../../dispatch/decision';
import {nativeEnabled} from '../../native-pipe';
import type {Provider} from '../../types';

type Choice=Pick<Provider,'selected'|'models'>;
let sequence=0;
function modelId(row:unknown){
  const value=row && typeof row==='object' && 'id' in row?row.id:row;
  return typeof value==='string' && value.trim()?value:null;
}

export function completeList(list:unknown[]){
  return list.every(row=>modelId(row)!==null);
}

// Request-local keys preserve equality without transmitting IDs or raw rows.
export function project(list:unknown[],choice?:Choice){
  const keys=new Map<string,number>();
  function key(id:string){
    if(!keys.has(id))keys.set(id,keys.size);
    return keys.get(id)!;
  }
  const rows=list.map(row=>{
    const id=modelId(row);
    return id===null?null:{key:key(id),units:id.length};
  });
  return {detect:!choice,rows,selected:choice?.selected?.map(key)??[],manual:choice?.models.map(key)??[]};
}

export function mergeManualIds(list:unknown[],p:Choice){
  const keep=new Set(p.selected);
  const found=list.filter(x=>{
    const id=modelId(x);
    return id!==null && (!keep.size || keep.has(id));
  });
  const listed=new Set(found.map(modelId));
  const manual=[...new Set(p.models)].filter(id=>!listed.has(id));
  return [...found,...manual.map(id=>({id}))];
}

function positions(values:unknown,length:number):values is number[]{
  return Array.isArray(values)&&values.every((n,i)=>Number.isSafeInteger(n)&&n>=0&&n<length&&(!i||n>values[i-1]));
}

async function nativeRows(list:unknown[],choice?:Choice){
  const frame=project(list,choice);
  const raw=await decision('PGC',{id:++sequence,...frame},AbortSignal.timeout(15000));
  try{
    const {rows,manual}=JSON.parse(raw);
    if(!positions(rows,list.length)||!positions(manual,frame.manual.length))throw Error();
    const seen=new Set<number>(),selected=new Set(frame.selected);
    const found=rows.map(i=>{
      const entry=frame.rows[i];
      if(!entry || (frame.detect && (entry.units>=200||seen.has(entry.key))) ||
         (selected.size&&!selected.has(entry.key)))throw Error();
      seen.add(entry.key);
      return list[i];
    });
    // Refresh needs every duplicate because a later row can revise metadata.
    if(!frame.detect && rows.length!==frame.rows.filter(r=>r&&(!selected.size||selected.has(r.key))).length)throw Error();
    for(const i of manual){
      const key=frame.manual[i];
      if(seen.has(key))throw Error();
      seen.add(key);
      found.push({id:choice!.models[i]});
    }
    // A truncated plan must never cause authoritative removal.
    if(frame.manual.some(k=>!seen.has(k))||frame.rows.some(r=>r &&
      (!frame.detect||r.units<200)&&(!selected.size||selected.has(r.key))&&!seen.has(r.key)))throw Error();
    return found;
  }catch{
    throw Error('Invalid compatible model selection. Existing models were kept.');
  }
}

export async function refreshRows(list:unknown[],p:Choice){
  return nativeEnabled?nativeRows(list,{selected:p.selected?.slice(),models:p.models.slice()}):mergeManualIds(list,p);
}

export async function pickerIds(list:unknown[]){
  const rows=nativeEnabled?await nativeRows(list):list;
  const ids=rows.map(modelId).filter((id):id is string=>id!==null&&id.length<200);
  return [...new Set(ids)].sort((a,b)=>a.localeCompare(b));
}
