import type {IncomingMessage} from 'node:http';
import {Readable} from 'node:stream';
import {createBrotliDecompress,createGunzip,createInflate} from 'node:zlib';
import {compatibleRequest,hasCompatibleTransport} from '../../native-parent';
import {networkFetch} from '../../transport';
import type {SelectedExit,CompatibleSender} from '../../routing/selected-fetch';

function failure(){return Error('Compatible provider connection failed');}

function upstream(reply:IncomingMessage){
  const status=reply.statusCode;
  if(!status||status<200||status>599||reply.headers['x-pg-upstream']!=='1')throw failure();
  const headers=new Headers();
  for(let i=0;i<reply.rawHeaders.length;i+=2){
    const key=reply.rawHeaders[i].toLowerCase();
    if(!['x-pg-upstream','connection','transfer-encoding','keep-alive'].includes(key))
      headers.append(key,reply.rawHeaders[i+1]);
  }
  if([204,205,304].includes(status)){
    reply.resume();
    return new Response(null,{status,headers});
  }
  let source:Readable=reply;
  const encoding=headers.get('content-encoding')?.toLowerCase();
  if(encoding&&encoding!=='identity'){
    const decoder=encoding==='gzip'?createGunzip():encoding==='br'?createBrotliDecompress():encoding==='deflate'?createInflate():null;
    if(!decoder)throw failure();
    reply.on('error',error=>decoder.destroy(error));
    decoder.once('close',()=>reply.destroy());
    source=reply.pipe(decoder);
    headers.delete('content-encoding');
    headers.delete('content-length');
  }
  return new Response(Readable.toWeb(source) as unknown as ReadableStream<Uint8Array>,{status,headers});
}

function nativeCompatible(exit:SelectedExit,url:string,token:string|undefined,signal:AbortSignal,chat?:string){
  signal.throwIfAborted();
  const prefix=JSON.stringify({exit,url,token:token||undefined});
  const bytes=Buffer.from(chat===undefined?prefix:prefix.slice(0,-1)+',"chat":'+chat+'}');
  return new Promise<Response>((resolve,reject)=>{
    const req=compatibleRequest(bytes,signal);
    req.once('response',reply=>{
      try{resolve(upstream(reply));}
      catch{reply.destroy();reject(failure());}
    });
    req.on('error',()=>reject(signal.aborted?signal.reason:failure()));
    req.end(bytes);
  });
}

export function compatibleFetch(url:string,token:string|undefined,routeId:string,signal:AbortSignal,chat?:string){
  const headers:Record<string,string>={};
  if(token)headers.authorization='Bearer '+token;
  if(chat!==undefined)headers['content-type']='application/json';
  const init=chat===undefined?{headers,signal}:{headers,signal,method:'POST',body:chat};
  // Only networkFetch can select the exit. Never retry through another
  // transport after sending a request, even if the private connection is lost.
  const send:CompatibleSender|undefined=hasCompatibleTransport()?(exit,attempt)=>nativeCompatible(exit,url,token,attempt,chat):undefined;
  return networkFetch(url,init,routeId,send);
}
