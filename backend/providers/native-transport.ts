import type {IncomingMessage} from 'node:http';
import {Readable} from 'node:stream';
import {createBrotliDecompress,createGunzip,createInflate} from 'node:zlib';
import {compatibleRequest,hasCompatibleTransport} from '../native-parent';
import {networkFetch} from '../transport';
import type {SelectedExit,CompatibleSender} from '../routing/selected-fetch';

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

type Provider={kind:'qwenwork'|'workbuddy'|'deepai'|'zai',headers:Record<string,string>};

function nativeCompatible(exit:SelectedExit,url:string,token:string|undefined,signal:AbortSignal,chat?:string,provider?:Provider){
  signal.throwIfAborted();
  const prefix=JSON.stringify({exit,url,token:token||undefined,provider});
  const bytes=Buffer.from(chat===undefined?prefix:prefix.slice(0,-1)+',"chat":'+chat+'}');
  return sendNative(bytes,signal);
}

function sendNative(bytes:Buffer,signal:AbortSignal){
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


export function nativeSender(url:string,token?:string,body?:string,provider?:Provider):CompatibleSender|undefined{
  if(!hasCompatibleTransport())return;
  return (exit,attempt)=>nativeCompatible(exit,url,token,attempt,body,provider);
}

export function freebuffSender(url:string,operation:'catalog'|'bearerChat'|'webChat'|'webStream'|'webRead'|'deleteThread'
    |'sessionRead'|'sessionWrite'|'sessionDelete'|'agentRun'|'deviceKeyRegister',
    headers:Record<string,string>,body?:string,gzip=false):CompatibleSender|undefined{
  if(!hasCompatibleTransport())return;
  return (exit,signal)=>{
    signal.throwIfAborted();
    const prefix=JSON.stringify({exit,url,freebuff:{operation,headers,gzip}});
    // Native compression must see the exact JSON used for signing.
    return sendNative(Buffer.from(body===undefined?prefix:prefix.slice(0,-1)+',"chat":'+body+'}'),signal);
  };
}

export type FreebuffControlOperation =
  | 'adsAuction'
  | 'adsImpression'
  | 'cliCode'
  | 'cliStatus'
  | 'cliLogout'
  | 'extrasGet'
  | 'extrasPost'
  | 'deviceCapabilities'
  | 'deviceConnect'
  | 'deviceRegister'
  | 'deviceProject'
  | 'deviceEvents'
  | 'deviceAuthorize'
  | 'deviceResults'
  | 'workspaceRead'
  | 'workspaceStream'
  | 'workspaceSend';

export function freebuffControlSender(
  url: string,
  operation: FreebuffControlOperation,
  headers: Record<string, string>,
  body?: string,
): CompatibleSender | undefined {
  if (!hasCompatibleTransport()) return;
  return (exit, signal) => {
    signal.throwIfAborted();
    const bytes = Buffer.from(JSON.stringify({ exit, url, freebuffControl: { operation, headers, body } }));
    return sendNative(bytes, signal);
  };
}

export type DeepaiOperation =
  | 'models'
  | 'theos'
  | 'usageSummary'
  | 'authExchange'
  | 'webSearch'
  | 'findService'
  | 'speechToText';

export function deepaiSender(
  url: string,
  operation: DeepaiOperation,
  headers: Record<string, string>,
  payload?: { body?: string; bodyBase64?: string },
): CompatibleSender | undefined {
  if (!hasCompatibleTransport()) return;
  return (exit, signal) => {
    signal.throwIfAborted();
    const bytes = Buffer.from(JSON.stringify({ exit, url, deepai: { operation, headers, ...payload } }));
    return sendNative(bytes, signal);
  };
}

export type ZaiOperation =
  | 'balance'
  | 'billingPreview'
  | 'billingClaim'
  | 'marketingTouch'
  | 'eventReport'
  | 'oauthCliInit'
  | 'oauthCliPoll'
  | 'oauthCliCallback'
  | 'workosAuthenticate'
  | 'chatOauthAuthorize'
  | 'chatAuthRefresh'
  | 'clientConfigs'
  | 'edgeProbe';

export function zaiSender(
  url: string,
  operation: ZaiOperation,
  headers: Record<string, string>,
  body?: string,
): CompatibleSender | undefined {
  if (!hasCompatibleTransport()) return;
  return (exit, signal) => {
    signal.throwIfAborted();
    const bytes = Buffer.from(JSON.stringify({ exit, url, zai: { operation, headers, body } }));
    return sendNative(bytes, signal);
  };
}

export type ZaiMailOperation = 'cfApi' | 'inboxProbe' | 'inboxFetch';
export type ZaiMailMultipartPart = {
  name: string;
  filename?: string;
  contentType?: string;
  value: string;
};

export function zaiMailSender(
  url: string,
  operation: ZaiMailOperation,
  opts: {
    method?: string;
    headers?: Record<string, string>;
    body?: string;
    multipart?: ZaiMailMultipartPart[];
  } = {},
): CompatibleSender | undefined {
  if (!hasCompatibleTransport()) return;
  return (exit, signal) => {
    signal.throwIfAborted();
    const bytes = Buffer.from(JSON.stringify({ exit, url, zaiMail: { operation, ...opts } }));
    return sendNative(bytes, signal);
  };
}

export type QwenworkOperation =
  | 'deviceTokenRefresh'
  | 'deviceTokenPoll'
  | 'desktopSessions'
  | 'accessTokensExchange'
  | 'chatModes'
  | 'accountContext'
  | 'userBalance';

export function qwenworkSender(
  url: string,
  operation: QwenworkOperation,
  headers: Record<string, string>,
  body?: string,
): CompatibleSender | undefined {
  if (!hasCompatibleTransport()) return;
  return (exit, signal) => {
    signal.throwIfAborted();
    const bytes = Buffer.from(JSON.stringify({ exit, url, qwenwork: { operation, headers, body } }));
    return sendNative(bytes, signal);
  };
}

export type WorkbuddyOperation =
  | 'tokenRefresh'
  | 'config'
  | 'resourceCn'
  | 'resourceSummary'
  | 'authState'
  | 'authToken'
  | 'loginAccount';

export function workbuddySender(
  url: string,
  operation: WorkbuddyOperation,
  headers: Record<string, string>,
  body?: string,
): CompatibleSender | undefined {
  if (!hasCompatibleTransport()) return;
  return (exit, signal) => {
    signal.throwIfAborted();
    const bytes = Buffer.from(JSON.stringify({ exit, url, workbuddy: { operation, headers, body } }));
    return sendNative(bytes, signal);
  };
}

export type RelayDeployOperation = 'platformApi' | 'relayVerify';

export function relayDeploySender(
  url: string,
  operation: RelayDeployOperation,
  opts: {
    method?: string;
    headers: Record<string, string>;
    body?: string;
    bodyBase64?: string;
    multipart?: ZaiMailMultipartPart[];
  },
): CompatibleSender | undefined {
  if (!hasCompatibleTransport()) return;
  return (exit, signal) => {
    signal.throwIfAborted();
    const bytes = Buffer.from(JSON.stringify({ exit, url, relayDeploy: { operation, ...opts } }));
    return sendNative(bytes, signal);
  };
}

export type AuxHttpOperation =
  | 'publicIpTrace'
  | 'acme'
  | 'webhook'
  | 'poolWarm'
  | 'proxyList'
  | 'surfsharkServers'
  | 'warpTrace'
  | 'geoLookup'
  | 'htmlProbe'
  | 'tempMail';

export function auxHttpSender(
  url: string,
  operation: AuxHttpOperation,
  opts: {
    method?: string;
    headers?: Record<string, string>;
    body?: string;
    insecureLoopback?: boolean;
  } = {},
): CompatibleSender | undefined {
  if (!hasCompatibleTransport()) return;
  return (exit, signal) => {
    signal.throwIfAborted();
    const bytes = Buffer.from(JSON.stringify({ exit, url, aux: { operation, ...opts } }));
    return sendNative(bytes, signal);
  };
}

export function opencodeSender(
  url: string,
  opts: {
    method?: string;
    headers?: Record<string, string>;
    body?: string;
    bodyBase64?: string;
  } = {},
): CompatibleSender | undefined {
  if (!hasCompatibleTransport()) return;
  return (exit, signal) => {
    signal.throwIfAborted();
    const bytes = Buffer.from(JSON.stringify({ exit, url, opencode: opts }));
    return sendNative(bytes, signal);
  };
}

export function mcpSender(url:string,method:string,headers:Record<string,string>,body?:string):CompatibleSender|undefined{
  if(!hasCompatibleTransport())return;
  return (exit,signal)=>{
    signal.throwIfAborted();
    if(exit.kind==='relay')throw Error('MCP requires a direct or proxy connection.');
    const bytes=Buffer.from(JSON.stringify({exit,url,mcp:{method,headers,body}}));
    return sendNative(bytes,signal);
  };
}

export function pooledChat(kind:Provider['kind'],url:string,route:string,signal:AbortSignal,
    headers:Record<string,string>,payload:object){
  const body=JSON.stringify(payload);
  const init={method:'POST',signal,redirect:'error' as const,body,headers};
  return networkFetch(url,init,route,nativeSender(url,undefined,body,{kind,headers}));
}
