import {forget,listen,sendFrame} from '../native-pipe';

// Cancellable decisions have no hold to release. Drop the reply listener on
// disconnect, including when a late decision races a subsequent request.
export function decision<T extends {id:number}>(channel:'PGF'|'PGC'|'PGR'|'PGX'|'PGD'|'PGH'|'PGM'|'PGW',frame:T,signal?:AbortSignal) {
  const key=channel.slice(2)+frame.id;
  return new Promise<string>((resolve,reject)=>{
    signal?.throwIfAborted();
    const cleanup=()=>{
      forget(key);
      signal?.removeEventListener('abort',cancel);
    };
    const cancel=()=>{cleanup();reject(signal?.reason);};
    signal?.addEventListener('abort',cancel,{once:true});
    listen(key,reply=>{cleanup();resolve(reply);});
    try {sendFrame(channel,frame);}
    catch(error){cleanup();reject(error);}
  });
}
