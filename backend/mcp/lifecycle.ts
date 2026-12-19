import {transform,type ProviderBridge} from '../providers/native-transform';

export type Snapshot={
  intent:'sync'|'acquire'|'reconnect';
  state:'off'|'connecting'|'ready'|'error';
  enabled:boolean;same:boolean;opening:boolean;connected:boolean;cooling:boolean;
};
type Action='disable'|'connect'|'join'|'reuse'|'defer';

export function lifecycle(snapshot:Snapshot,bridge?:ProviderBridge):Action{
  const {intent,state,enabled,same,opening,connected,cooling}=snapshot;
  if(bridge){
    const invalid=()=>Error('Invalid native MCP connection decision.');
    const result=transform({op:'lifecycle',snapshot},bridge,invalid);
    if(!['disable','connect','join','reuse','defer'].includes(result)
      ||(!enabled&&result!=='disable')||(result==='reuse'&&(!connected||!same||state!=='ready'))
      ||(result==='join'&&(!opening||!same)))throw invalid();
    return result;
  }
  if(!enabled)return 'disable';
  if(!same)return 'connect';
  if(opening)return 'join';
  if(intent==='reconnect')return 'connect';
  if(state==='ready'&&connected)return 'reuse';
  if(state==='error'&&(cooling||intent==='sync'))return 'defer';
  return 'connect';
}
