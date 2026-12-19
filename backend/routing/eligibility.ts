import type {Route,Settings} from '../types';

export type Scope='listed'|'spread'|'standby'|'last';
export type Eligibility=(bytes:Buffer)=>number;

export function carries(route:Pick<Route,'only'>,kind?:string){
  return !route.only||route.only===kind||
    (route.only==='kilo'&&['openai','workbuddy','qwenwork','zai','deepai','freebuff'].includes(kind??''));
}

export function eligible(
  route:Route,kind:string|undefined,scope:Scope,
  settings:Pick<Settings,'allowDirect'|'spreadDirect'>,now:number,kiloUntil:number,
  evaluate?:Eligibility,
){
  const direct=route.kind==='direct';
  const publicPool=route.id==='proxy-pool';
  const exhaustedUntil=route.kind==='warp'?0:route.exhaustedUntil||0;
  if(evaluate){
    const decision=evaluate(Buffer.from(JSON.stringify({
      scope,kind:kind??'',only:route.only||'',enabled:!!route.enabled,
      ephemeral:!!route.ephemeral,publicPool,direct,
      allowDirect:settings.allowDirect===true,spreadDirect:settings.spreadDirect===true,
      now,cooldownUntil:route.cooldownUntil||0,exhaustedUntil,kiloUntil,
    })));
    if(decision!==0&&decision!==1)throw Error('Invalid network eligibility decision');
    return decision===1;
  }
  if(!route.enabled||!carries(route,kind)||(route.cooldownUntil||0)>now)return false;
  if((!kind||kind==='free')&&exhaustedUntil>now)return false;
  if(kind==='kilo'&&kiloUntil>now)return false;
  if(scope==='listed')return true;
  if(scope==='last')return direct&&settings.allowDirect===true;
  if(route.ephemeral)return false;
  if(publicPool&&kind&&!['free','kilo','zai','deepai','freebuff'].includes(kind))return false;
  return !direct||(scope==='spread'?settings.spreadDirect:settings.allowDirect)===true;
}
