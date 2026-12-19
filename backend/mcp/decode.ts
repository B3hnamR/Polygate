import type {ProviderBridge} from '../providers/native-transform';
import type {Msg} from './types';

const methods=['initialize','ping','tools/list','tools/call'] as const;
type Action=typeof methods[number]|'invalid'|'unsupported';
type Step=['invalid',Pick<Msg,'id'>]|[Exclude<Action,'invalid'>,Msg];
type Plan={error:-32700|-32600}|[batch:boolean,actions:Step[]];

function classify(m:any):Action|undefined {
  if(m?.jsonrpc!=='2.0'||typeof m.method!=='string')return m?.id===undefined?undefined:'invalid';
  if(m.id==null)return;
  return methods.find(method=>method===m.method)??'unsupported';
}

function standalone(input:Buffer):Plan{
  let body;
  try{body=JSON.parse(input.toString());}catch{return {error:-32700};}
  if(!body||typeof body!=='object')return {error:-32700};
  const batch=Array.isArray(body);
  const items=batch?body:[body];
  if(!items.length||items.length>100)return {error:-32600};
  const actions:Step[]=[];
  for(const item of items){
    const action=classify(item);
    if(action==='invalid')actions.push(['invalid',item]);
    else if(action)actions.push([action,item]);
  }
  return [batch,actions];
}

export function decodeRequests(input:Buffer,bridge?:ProviderBridge):Plan{
  if(input.length>4*1024*1024)throw Error('MCP request exceeds 4 MiB');
  if(!input.length)return {error:-32700};
  if(!bridge)return standalone(input);
  const invalid=()=>Error('Invalid native MCP request plan.');
  // The decoder copies each selected message once and adds at most 100 action labels.
  let out=Buffer.alloc(input.length+4096);
  let length=bridge(input,out);
  // Lossy UTF-8 conversion may expand malformed byte sequences.
  if(Number.isSafeInteger(length)&&-length>out.length&&-length<=input.length*3+4096){
    out=Buffer.alloc(-length);
    length=bridge(input,out);
  }
  if(!Number.isSafeInteger(length)||length<1||length>out.length)throw invalid();
  let plan;
  try{plan=JSON.parse(out.toString('utf8',0,length));}catch{throw invalid();}
  if(plan?.error===-32700||plan?.error===-32600)return {error:plan.error};
  if(!Array.isArray(plan)||plan.length!==2||typeof plan[0]!=='boolean'||
    !Array.isArray(plan[1])||plan[1].length>(plan[0]?100:1))throw invalid();
  for(const row of plan[1]){
    if(!Array.isArray(row)||row.length!==2||classify(row[1])!==row[0])throw invalid();
  }
  return [plan[0],plan[1]];
}
