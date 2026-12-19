import {createHash} from 'node:crypto';
import {transform,type ProviderBridge} from '../providers/native-transform';

type Server={id:string;name:string};
type Row=[id:string,server:string,tool:string];

const suffix=(text:string)=>createHash('sha1').update(text).digest('hex').slice(0,6);

function legacyName([id,server,tool]:Row,used:Map<string,unknown>){
  let name=(server+'__'+tool).replace(/[^A-Za-z0-9_-]/g,'_');
  if(name.length>64)name=name.slice(0,57)+'_'+suffix(name);
  if(!used.has(name))return name;
  const seed=id+'/'+tool;
  const prefix=name.slice(0,57)+'_';
  let candidate=prefix+suffix(seed);
  for(let i=1;used.has(candidate);i++)candidate=prefix+suffix(seed+'/'+i);
  return candidate;
}

// Assign names across all configured servers before applying per-key visibility.
// Only IDs, public server names, and original tool names reach the native library.
export function indexTools<S extends Server>(servers:S[],tools:(s:S)=>readonly {name:string}[],bridge?:ProviderBridge){
  const entries=servers.flatMap(server=>tools(server).map(({name:tool})=>({server,tool})));
  const rows:Row[]=entries.map(({server,tool})=>[server.id,server.name,tool]);
  const invalid=()=>Error('Invalid native MCP tool index.');
  const assigned=bridge?transform({op:'names',rows},bridge,invalid):undefined;
  if(bridge&&(!Array.isArray(assigned)||assigned.length!==rows.length))throw invalid();

  const byName=new Map<string,{server:S;tool:string}>();
  const reverse=new Map<string,Map<string,string>>();
  entries.forEach(({server,tool},i)=>{
    const names=reverse.get(server.id)??new Map<string,string>();
    const existing=names.get(tool);
    const name=bridge?assigned[i]:existing??legacyName(rows[i],byName);
    if(typeof name!=='string'||!/^[A-Za-z0-9_-]{1,64}$/.test(name)
      ||(existing?existing!==name:byName.has(name)))throw invalid();
    byName.set(name,{server,tool});
    names.set(tool,name);
    reverse.set(server.id,names);
  });
  return {
    byName,
    nameOf(server:S,tool:{name:string}){
      const name=reverse.get(server.id)?.get(tool.name);
      if(!name)throw invalid();
      return name;
    },
  };
}
