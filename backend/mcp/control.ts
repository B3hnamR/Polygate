import {transform,type ProviderBridge} from '../providers/native-transform';
import {PROTOCOLS} from './protocol';

export type Control=
  | {kind:'start';version:string}
  | {kind:'ready';protocol:string}
  | {kind:'cancel';id:number;caller?:boolean}
  | {kind:'incoming';method:string;identified:boolean}
  | {kind:'page';page:number;more:boolean;repeated:boolean};

function reference(c:Control):any{
  switch(c.kind){
    case 'start':return {protocolVersion:PROTOCOLS[0],capabilities:{roots:{listChanged:false}},
      clientInfo:{name:'Polygate',title:'Polygate MCP hub',version:c.version}};
    case 'ready':return {protocol:PROTOCOLS.includes(c.protocol)?c.protocol:PROTOCOLS[0],
      message:{jsonrpc:'2.0',method:'notifications/initialized'}};
    case 'cancel':return {jsonrpc:'2.0',method:'notifications/cancelled',params:{requestId:c.id,reason:c.caller?'Cancelled in Polygate':'Timed out in Polygate'}};
    case 'page':return !c.more?'done':c.repeated?'cycle':c.page>=20?'limit':'next';
    case 'incoming':
      if(!c.identified)return {action:c.method==='notifications/tools/list_changed'?'refresh':'ignore'};
      if(!c.method)return {action:'settle'};
      if(c.method==='ping')return {action:'reply',result:{}};
      if(c.method==='roots/list')return {action:'reply',result:{roots:[]}};
      return {action:'reply',error:{code:-32601,message:'Polygate does not support '+c.method}};
  }
}

const invalid=()=>Error('Invalid native MCP client decision.');
export function control(command:Control,bridge?:ProviderBridge){
  if(!bridge)return reference(command);
  const r=transform({op:'client',command},bridge,invalid);
  switch(command.kind){
    case 'start':
      if(r?.clientInfo?.version!==command.version||r?.capabilities?.roots?.listChanged!==false
        ||!PROTOCOLS.includes(r?.protocolVersion))throw invalid();
      break;
    case 'ready':
      if(!PROTOCOLS.includes(r?.protocol)||r?.message?.method!=='notifications/initialized'||r.message.jsonrpc!=='2.0')throw invalid();
      break;
    case 'cancel':
      if(r?.params?.requestId!==command.id||r.method!=='notifications/cancelled'||r.jsonrpc!=='2.0')throw invalid();
      break;
    case 'page':
      if(!['done','cycle','limit','next'].includes(r)||(r==='next'&&(!command.more||command.page>=20||command.repeated)))throw invalid();
      break;
    case 'incoming':
      if(!['reply','ignore','settle','refresh'].includes(r?.action))throw invalid();
      if(r.action==='reply'&&(!command.identified||(!r.result&&r.error?.code!==-32601)))throw invalid();
      break;
  }
  return r;
}
