import {randomUUID} from 'node:crypto';
import {transform,type ProviderBridge} from '../providers/native-transform';
import hub from '../../shared/mcp/hub.json';

export const PROTOCOLS=hub.protocols;
const invalid=()=>Error('Invalid native MCP protocol result.');

export function initialize(asked:string,scope:string,version:string,bridge?:ProviderBridge){
  if(bridge){
    const value=transform({op:'initialize',asked,scope,version},bridge,invalid);
    if(!PROTOCOLS.includes(value?.protocolVersion)||value?.serverInfo?.version!==version
      ||value?.capabilities?.tools?.listChanged!==false||typeof value?.serverInfo?.name!=='string'
      ||typeof value.serverInfo.title!=='string'||(!scope&&typeof value.instructions!=='string'))throw invalid();
    return value;
  }
  return {
    protocolVersion:PROTOCOLS.includes(asked)?asked:PROTOCOLS[0],
    capabilities:{tools:{listChanged:false}},
    serverInfo:{
      name:scope?'polygate-'+scope:'polygate',
      title:scope?scope+' via Polygate':'Polygate MCP hub',
      version,
    },
    ...(scope?{}:{instructions:hub.instructions}),
  };
}

type Action='open'|'touch'|'close';
export function sessionRegistry(bridge?:ProviderBridge){
  const entries=new Map<string,{owner:string;last:number}>();
  return (action:Action,owner:string,id='',now=Date.now()):string|null=>{
    if(bridge){
      const result=transform({op:'session',action,owner,id,now},bridge,invalid);
      if(result===null&&action!=='open')return null;
      if(typeof result!=='string'||!/^[a-f0-9]{8}-(?:[a-f0-9]{4}-){3}[a-f0-9]{12}$/.test(result)
        ||(action!=='open'&&result!==id))throw invalid();
      return result;
    }
    if(action==='open'){
      if(entries.size>=2000){
        for(const [key,entry] of entries)if(now-entry.last>86400000)entries.delete(key);
        if(entries.size>=2000)entries.delete(entries.keys().next().value!);
      }
      const next=randomUUID();
      entries.set(next,{owner,last:now});
      return next;
    }
    const session=entries.get(id);
    if(!session||session.owner!==owner)return null;
    if(action==='touch')session.last=now;
    else entries.delete(id);
    return id;
  };
}
