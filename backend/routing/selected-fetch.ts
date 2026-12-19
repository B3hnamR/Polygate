// The route owner supplies the exact attempt signal and resolved proxy. A failed
// native attempt must propagate into the normal route policy without a replay.
export type SelectedExit={kind:'direct'}|{kind:'proxy',url:string};
export type CompatibleSender=(exit:SelectedExit,signal:AbortSignal)=>Promise<Response>;

export function selectedFetch(url:string,init:RequestInit,send?:CompatibleSender){
  if(!send)return fetch(url,init);
  return send({kind:'direct'},attemptSignal(init));
}

export function proxyFetch(url:string,init:RequestInit,send:CompatibleSender|undefined,proxy:string){
  if(!proxy?.trim())throw Error('Missing selected proxy URL');
  if(!send)return fetch(url,{...init,proxy});
  return send({kind:'proxy',url:proxy},attemptSignal(init));
}

function attemptSignal(init:RequestInit){
  if(!init.signal)throw Error('Missing compatible attempt signal');
  init.signal.throwIfAborted();
  return init.signal;
}
