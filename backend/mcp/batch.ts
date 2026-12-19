import {transform,type ProviderBridge} from '../providers/native-transform';

const methods=['initialize','ping','tools/list','tools/call'] as const;
type Action=typeof methods[number]|'invalid'|'skip'|'unsupported';
type Descriptor={version:boolean;method:string|null;identified:boolean;notification:boolean};
export type Batch={error:-32700|-32600}|{actions:Action[]};

export function referenceBatch(batch:boolean,count:number,rows:Descriptor[]):Batch{
  if(batch&&(count===0||count>100))return {error:-32600};
  if(!batch&&!count)return {error:-32700};
  return {actions:rows.map(row=>{
    if(!row.version||row.method===null)return row.identified?'invalid':'skip';
    if(row.notification)return 'skip';
    return methods.find(m=>m===row.method)??'unsupported';
  })};
}

export function planBatch(body:unknown,bridge?:ProviderBridge):Batch{
  const batch=Array.isArray(body);
  const items=batch?body:body&&typeof body==='object'?[body]:[];
  const count=items.length;
  const rows:Descriptor[]=count>100?[]:items.map(m=>({
    version:m?.jsonrpc==='2.0',
    method:typeof m?.method==='string'?m.method:null,
    identified:m?.id!==undefined,
    notification:m?.id==null,
  }));
  if(!bridge)return referenceBatch(batch,count,rows);
  const invalid=()=>Error('Invalid native MCP batch plan.');
  const result=transform({op:'batch',batch,count,rows},bridge,invalid);
  if(!count||count>100){
    if(result?.error!==(batch?-32600:-32700))throw invalid();
    return {error:result.error};
  }
  if(!Array.isArray(result?.actions)||result.actions.length!==count)throw invalid();
  for(const [i,action] of result.actions.entries()){
    if(action==='invalid'||action==='skip'||action==='unsupported')continue;
    const row=rows[i];
    // Never let an incorrect adapter promote a notification or change the method.
    if(!methods.includes(action)||action!==row.method||!row.version||row.notification)throw invalid();
  }
  return {actions:result.actions};
}
