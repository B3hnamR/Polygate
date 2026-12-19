import {transform,type ProviderBridge} from '../providers/native-transform';

export type Identity={
  dashboard:boolean;admitted:boolean;presented:boolean;unchanged:boolean;
  enabled:boolean;expires:number;now:number;used:number;budget:number;hub:boolean;
};
export type Grants={
  enabled:boolean;caller:string|null;keys:string[];disabled:string[];
  shared:[string,string][]|null;tools:[string,string][];
};
type Decision='allow'|'required'|'changed'|'inactive'|'off';
const invalid=()=>Error('Invalid native MCP access decision.');

export function accessDecision(identity:Identity,bridge?:ProviderBridge):Decision{
  if(bridge){
    const value=transform({op:'access',identity},bridge,invalid);
    if(!['allow','required','changed','inactive','off'].includes(value))throw invalid();
    return value;
  }
  const i=identity;
  if(!i.admitted){
    if(!i.dashboard||i.presented)return 'required';
  }else{
    if(!i.presented||!i.unchanged)return 'changed';
    if(!i.enabled||(i.expires&&i.expires<i.now)||(i.budget&&i.used>=i.budget))return 'inactive';
  }
  return i.hub?'allow':'off';
}

export function visibleTools(grants:Grants,bridge?:ProviderBridge):number[]{
  if(bridge){
    const rows=transform({op:'visible',grants},bridge,invalid);
    if(!Array.isArray(rows)||rows.some((n,i)=>!Number.isSafeInteger(n)||n<0||n>=grants.tools.length||(i>0&&n<=rows[i-1])))throw invalid();
    return rows;
  }
  const {caller,keys,shared,tools,disabled}=grants;
  if(!grants.enabled||(caller!==null&&keys.length&&!keys.includes(caller)))return [];
  const selected=shared&&new Set(shared.map(row=>JSON.stringify(row)));
  return tools.flatMap(([name,hash],i)=>disabled.includes(name)||
    (selected&&(!hash||!selected.has(JSON.stringify([name,hash]))))?[]:[i]);
}
