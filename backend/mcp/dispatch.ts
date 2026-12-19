import {indexTools} from './names';
import {transform,type ProviderBridge} from '../providers/native-transform';

type Server={id:string;name:string};
type Target<S>={builtin:string}|{server:S;tool:string}|null;

export function resolveTool<S extends Server>(name:string,scope:string,servers:S[],
  tools:(s:S)=>readonly {name:string}[],bridge?:ProviderBridge):Target<S>{
  const builtin=scope==='polygate'?name:!scope&&name.startsWith('polygate__')?name.slice(10):undefined;
  if(!bridge){
    if(builtin!==undefined)return {builtin};
    if(scope){
      const server=servers.find(s=>s.name===scope);
      return server?{server,tool:name}:null;
    }
    const hit=indexTools(servers,tools).byName.get(name);
    if(hit)return hit;
    const server=servers.find(s=>name.startsWith(s.name+'__'));
    return server?{server,tool:name.slice(server.name.length+2)}:null;
  }
  const invalid=()=>Error('Invalid native MCP dispatch target.');
  const rows=builtin!==undefined?[]:servers.map(s=>[s.id,s.name,scope?[]:tools(s).map(t=>t.name)]);
  const result=transform({op:'dispatch',target:{name,scope,servers:rows}},bridge,invalid);
  if(result===null)return null;
  if(builtin!==undefined){
    if(result?.builtin!==builtin)throw invalid();
    return {builtin};
  }
  if(!Number.isSafeInteger(result?.index)||!servers[result.index]||typeof result.tool!=='string')throw invalid();
  const server=servers[result.index],tool=result.tool;
  if(scope?(scope!==server.name||tool!==name):
    (!name.startsWith(server.name+'__')||(name!==server.name+'__'+tool&&!tools(server).some(t=>t.name===tool))))throw invalid();
  return {server,tool};
}
