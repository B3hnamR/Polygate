import {Agent,request} from 'node:http';
import {GatewayError} from './queue';
import type {Protocol} from './protocols';

export const unavailable = () => new GatewayError('Request conversion unavailable', 503, 'gateway_error');
export const cancelled = () => new GatewayError('Request cancelled', 499, 'cancelled');
const agent = new Agent({keepAlive:true});
let parent: {port:number; secret:string; compatible:boolean} | undefined;

export function configureInput(address:string, secret:string, compatible=false) {
  if (!/^127\.0\.0\.1:[1-9]\d{0,4}$/.test(address) || !secret) throw unavailable();
  const port = Number(address.split(':')[1]);
  if (port > 65535) throw unavailable();
  parent = {port,secret,compatible};
}

export function clearInput() {
  parent = undefined;
  agent.destroy();
}

export function compatibleRequest(bytes:Buffer,signal:AbortSignal){
  if(!parent?.compatible)throw unavailable();
  return request({
    agent,hostname:'127.0.0.1',port:parent.port,method:'POST',path:'/_v2/compatible',signal,
    headers:{'x-pg-input':parent.secret,'content-type':'application/json','content-length':bytes.length},
  });
}

export const hasCompatibleTransport=()=>!!parent?.compatible;
export const hasParent=()=>!!parent;

export function parentRequest(path:`/_v2/normalize/${Protocol}`|'/_v2/usage',bytes:Buffer,signal:AbortSignal){
  if(!parent)throw unavailable();
  const {port,secret}=parent;
  return new Promise<{status:number,data:any}>((resolve,reject)=>{
    const req=request({
      agent,hostname:'127.0.0.1',port,method:'POST',path,
      signal:signal,headers:{'x-pg-input':secret,'content-type':'application/json','content-length':bytes.length},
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
    req.on('error',()=>reject(signal.aborted?cancelled():unavailable()));
    req.setTimeout(15000,()=>req.destroy(unavailable()));
    req.end(bytes);
  });
}
