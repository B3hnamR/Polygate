import type {Route} from '../types';
import {transform,type ProviderBridge} from '../providers/native-transform';

type Exit=Pick<Route,'id'|'kind'|'enabled'|'ephemeral'|'only'>;

export function mcpRoute(routes:readonly Exit[],selected:string,pin='',bridge?:ProviderBridge):string{
  const fixed=pin&&pin!=='direct';
  const usable=(r:Exit)=>r.enabled&&r.kind!=='relay'&&!r.ephemeral&&!r.only;
  if(bridge){
    const invalid=()=>Error('Invalid native MCP route.');
    const rows=routes.map(({id,kind,enabled,ephemeral,only})=>({id,enabled:!!enabled,relay:kind==='relay',private:!!ephemeral||!!only}));
    const choice=transform({op:'route',routes:rows,selected,pin},bridge,invalid);
    if(typeof choice!=='string'||!choice)throw invalid();
    if(fixed?choice!==pin:choice!=='direct'&&!routes.some(r=>r.id===choice&&usable(r)))throw invalid();
    return choice;
  }
  if(fixed)return pin;
  if(routes.find(r=>r.id==='direct')?.enabled!==false)return 'direct';
  return (routes.find(r=>r.id===selected&&usable(r))||routes.find(usable))?.id||'direct';
}
