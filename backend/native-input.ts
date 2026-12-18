import {needsOf,type Needs} from './plan';
import { Agent, request, type ServerResponse } from 'node:http';
import * as adapters from '../vendor/protocols/adapters.mjs';
import { toChat, type Protocol } from './protocols';
import { GatewayError } from './queue';

const unavailable = () => new GatewayError('Request conversion unavailable', 503, 'gateway_error');
const cancelled = () => new GatewayError('Request cancelled', 499, 'cancelled');
const agent = new Agent({keepAlive:true});
let parent: {port:number; secret:string} | undefined;

export function configureInput(address:string, secret:string) {
  if (!/^127\.0\.0\.1:[1-9]\d{0,4}$/.test(address) || !secret) throw unavailable();
  const port = Number(address.split(':')[1]);
  if (port > 65535) throw unavailable();
  parent = {port,secret};
}

export function clearInput() {
  parent = undefined;
  agent.destroy();
}

function reference(body:any,protocol:Protocol){
  const chat=toChat(body,protocol);
  return {chat,needs:needsOf(chat)};
}

// Runs only after client authentication and readJson's original byte limit.
// This connection uses no caller headers, proxy configuration or redirects.
export async function normalizeInput(body:any, protocol:Protocol, res:ServerResponse) {
  if (!parent) return reference(body,protocol);
  const {port,secret}=parent;
  const bytes=Buffer.from(JSON.stringify(body));
  if (bytes.length>8*1024*1024) return reference(body,protocol);
  if (res.destroyed) throw cancelled();
  const signal=new AbortController();
  const closed=()=>signal.abort();
  res.once('close',closed);
  try {
    const reply=await new Promise<{status:number,data:any}>((resolve,reject)=>{
      const req=request({
        agent,hostname:'127.0.0.1',port,method:'POST',path:'/_v2/normalize/'+protocol,
        signal:signal.signal,headers:{'x-pg-input':secret,'content-type':'application/json','content-length':bytes.length},
      }, response=>{
        const chunks:Buffer[]=[];
        response.on('data',part=>chunks.push(Buffer.from(part)));
        response.on('error',()=>reject(unavailable()));
        response.on('aborted',()=>reject(unavailable()));
        response.on('end',()=>{
          const status=response.statusCode;
          if(status===204) return resolve({status,data:null});
          if(status!==200 && status!==400) return reject(unavailable());
          try {resolve({status,data:JSON.parse(Buffer.concat(chunks).toString())});}
          catch {reject(unavailable());}
        });
      });
      req.on('error',()=>reject(signal.signal.aborted?cancelled():unavailable()));
      req.setTimeout(15000,()=>req.destroy(unavailable()));
      req.end(bytes);
    });
    if (signal.signal.aborted) throw cancelled();
    if (reply.status===204) return reference(body,protocol);
    if (reply.status===400) {
      const error=reply.data;
      if (typeof error?.message!=='string' || !['unsupported_parameter','invalid_request_error'].includes(error.type)) throw unavailable();
      throw new GatewayError(error.message,400,error.type);
    }
    const chat=reply.data?.chat;
    const needs:Needs=reply.data?.needs;
    if (typeof needs?.images!=='boolean'||typeof needs.tools!=='boolean'
      ||!Number.isSafeInteger(needs.tokens)||needs.tokens<0) throw unavailable();
    if (!Array.isArray(chat?.messages) || !chat.messages.length || typeof chat.model!=='string'
      || chat.model!==body.model || chat.stream!==true || chat.stream_options?.include_usage!==true) throw unavailable();
    if (protocol==='anthropic') {
      const prefix=adapters.anthropicToChatMessages(undefined,[])[0]?.content;
      if (prefix) {
        const first=chat.messages[0];
        if (first.role==='system') first.content=prefix+'\n\n'+first.content;
        else chat.messages.unshift({role:'system',content:prefix});
        return {chat,needs:needsOf(chat)};
      }
    }
    return {chat,needs};
  } finally {res.off('close',closed);}
}
