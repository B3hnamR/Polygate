import {forget, listen, nativeEnabled, sendFrame} from '../native-pipe';
import {GatewayError} from '../queue';

export type Failure = {
  kind:'http'|'transport'|'route';
  status:number;
  refused:boolean;
  remaining:boolean;
  pool:boolean;
  chain:boolean;
  later:boolean;
};
type Decision = 'retry'|'finish'|'repeat'|'next'|'reject';
let sequence=0;

// Standalone reference. "finish" ends this model, leaving candidate fallback
// to the original routing plan. "reject" stops the entire request.
export function referenceFailure(f:Failure):Decision {
  if(f.kind==='route') return f.later?'next':'reject';
  if(f.kind==='transport') return f.remaining?'retry':'finish';
  if(f.status===401 || f.status===403 || f.refused) {
    if(f.pool && f.remaining) return 'repeat';
    return f.chain && f.later?'finish':'reject';
  }
  return f.status>=500 && f.remaining?'retry':'finish';
}

const unavailable=()=>new GatewayError('Retry decision unavailable',503,'gateway_error');

export async function failureDecision(input:Failure,signal:AbortSignal):Promise<Decision> {
  signal.throwIfAborted();
  if(!nativeEnabled) return referenceFailure(input);
  const id=++sequence;
  const key='D'+id;
  const {kind,status,refused,remaining,pool,chain,later}=input;
  if(!Number.isInteger(status) || status<0 || status>65535) throw unavailable();
  const decision=await new Promise<Decision>((resolve,reject)=>{
    const cleanup=()=>{
      forget(key);
      signal.removeEventListener('abort',cancel);
    };
    const cancel=()=>{cleanup();reject(signal.reason);};
    signal.addEventListener('abort',cancel,{once:true});
    listen(key,value=>{
      cleanup();
      const blocked=refused || status===401 || status===403;
      if(value==='reject' || (value==='finish' && kind!=='route')
        ||(value==='retry' && remaining && (kind==='transport'||(kind==='http' && status>=500 && !blocked)))
        ||(value==='repeat' && remaining && kind==='http' && pool && blocked)
        ||(value==='next' && kind==='route' && later)) resolve(value);
      else reject(unavailable());
    });
    sendFrame('PGD',{id,kind,status,refused,remaining,pool,chain,later});
  });
  signal.throwIfAborted();
  return decision;
}
