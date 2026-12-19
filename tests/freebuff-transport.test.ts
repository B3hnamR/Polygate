import {FreebuffCatalogManager} from '../backend/providers/freebuff/catalog';
import {appendFileSync} from 'node:fs';
import {join} from 'node:path';
import {bearerGetSession,bearerCreateSession,bearerReuseSession,bearerHeartbeat,bearerDeleteSession,bearerStartRun,bearerFinishRun} from '../backend/providers/freebuff/session-client';
import {test,expect} from 'bun:test';
import {configureInput,clearInput} from '../backend/native-parent';
import {settings} from '../backend/state';
import {freebuffState} from '../backend/providers/freebuff/pool';
import {bearerChatCompletions,resetGzipRefusalForTests} from '../backend/providers/freebuff/chat-client';
import {webFreebuffSession,webAuthSession,webUsageSummary,webListThreads,webDeleteThread,webChatStream,webChatResponse} from '../backend/providers/freebuff/web-client';
import {freebuffSender} from '../backend/providers/native-transport';

const upstream={'x-pg-upstream':'1'};
const host='http://127.0.0.1:1';
async function fixture(reply:(frame:any,index:number)=>Response,run:(frames:any[])=>Promise<void>){
  const frames:any[]=[];
  const server=Bun.serve({hostname:'127.0.0.1',port:0,async fetch(request){
    expect(request.headers.get('x-pg-input')).toBe('synthetic');
    for(const field of ['cookie','authorization','content-encoding','x-freebuff-device-sig'])
      expect(request.headers.has(field)).toBe(false);
    const frame=await request.json();
    // Optional native parity fixture contains only path, operation and header names.
    const dir=process.env.PG_FREEBUFF_PARITY_DIR;
    if(dir){
      const {url,freebuff,chat}=frame as any;
      const shape={path:new URL(url).pathname,operation:freebuff.operation,
        fields:Object.keys(freebuff.headers),gzip:freebuff.gzip,body:chat!==undefined};
      appendFileSync(join(dir,'freebuff.ndjson'),JSON.stringify(shape)+'\n');
    }
    frames.push(frame);
    return reply(frame,frames.length);
  }});
  const previous=settings.freebuff;
  settings.freebuff={...freebuffState(),accounts:[],webHost:host,baseUrl:host,compressRequests:true};
  resetGzipRefusalForTests();
  configureInput('127.0.0.1:'+server.port,'synthetic',true);
  try{await run(frames);}finally{
    clearInput();
    resetGzipRefusalForTests();
    settings.freebuff=previous;
    server.stop(true);
  }
}

test('Freebuff retries only the explicit gzip refusal with the original chat and honors cooldown',async()=>{
  await fixture((_,i)=>i===1?
    Response.json({message:'Invalid JSON in request body'},{headers:upstream,status:400}):
    new Response('answer',{headers:upstream}),async frames=>{
    for(let i=0;i<2;i++){
      const response=await bearerChatCompletions('fixture',{text:'☃'.repeat(500)},'run',undefined,'direct',AbortSignal.timeout(3000));
      expect(await response.text()).toBe('answer');
    }
    expect(frames.map(f=>f.freebuff.gzip)).toEqual([true,false,false]);
    expect(frames[0].chat).toEqual(frames[1].chat);
    for(const frame of frames){
      expect(frame.url).toBe(host+'/api/v1/chat/completions');
      expect(frame.freebuff.operation).toBe('bearerChat');
      expect(frame.freebuff.headers.authorization).toBe('Bearer fixture');
      expect(frame.exit).toEqual({kind:'direct'});
    }
  });
});

test('Freebuff web endpoints keep cookie scope and stream the answer',async()=>{
  await fixture(({freebuff:f})=>f.operation==='webChat'?
    new Response('data: {"type":"delta","text":"hello"}\n\ndata: [DONE]\n\n',{headers:upstream}):
    Response.json({ok:true},{headers:upstream}),async frames=>{
    for(const read of [webFreebuffSession,webAuthSession,webUsageSummary,webListThreads])
      expect(await read('fixture=1','direct')).toEqual({ok:true});
    expect(await webDeleteThread('fixture=1','thread /1','direct')).toBe(true);
    const {response}=await webChatStream({cookie:'fixture=1',model:'test',content:'question',routeId:'direct',signal:AbortSignal.timeout(3000)});
    expect(await response.text()).toContain('hello');
    expect(frames.map(f=>f.freebuff.operation)).toEqual(['webRead','webRead','webRead','webRead','deleteThread','webChat']);
    expect(frames[4].url).toBe(host+'/api/chat/threads/thread%20%2F1');
    expect(frames[5].chat.content).toBe('question');
    for(const {freebuff:f} of frames){
      expect(f.headers.cookie).toBe('fixture=1');
      expect(f.headers.authorization).toBeUndefined();
    }
  });
});

test('Freebuff parent failures do not replay, and cancellation prevents transmission',async()=>{
  await fixture(()=>new Response('unmarked',{status:502}),async frames=>{
    const send=freebuffSender(host+'/api/web/usage-summary','webRead',{cookie:'fixture=1'})!;
    const exit={kind:'proxy' as const,url:'http://127.0.0.1:2'};
    await expect(send(exit,AbortSignal.timeout(3000))).rejects.toThrow('connection failed');
    expect(()=>send(exit,AbortSignal.abort())).toThrow();
    expect(frames.map(f=>f.exit)).toEqual([exit]);
  });
});

test('Freebuff session lifecycle keeps the selected exit through legacy admission and run tracking',async()=>{
  await fixture(frame=>frame.url.endsWith('/admission')?
    new Response('legacy',{status:404,headers:upstream}):
    Response.json({status:'active',run_id:'fixture-run'},{headers:upstream}),async frames=>{
    const args=['token','example','direct'] as const;
    expect((await bearerGetSession(...args)).status).toBe('active');
    expect((await bearerCreateSession('token','model','example','direct')).status).toBe('active');
    expect((await bearerReuseSession(...args)).status).toBe('active');
    expect(await bearerHeartbeat(...args)).toBe(true);
    const run=await bearerStartRun('token','agent','direct');
    expect(run).toBe('fixture-run');
    await bearerFinishRun('token',run,'direct');
    expect(await bearerDeleteSession(...args)).toBe(true);
    expect(frames.map(f=>f.freebuff.operation)).toEqual([
      'sessionRead','sessionWrite','sessionWrite','sessionWrite','sessionRead','agentRun','agentRun','sessionDelete',
    ]);
    expect(frames[1].url).toBe(host+'/api/v1/freebuff/session/admission');
    expect(frames[2].url).toBe(host+'/api/v1/freebuff/session');
    expect(frames[3].url).toBe(host+'/api/v1/freebuff/session/reuse');
    expect(frames[5].chat.action).toBe('START');
    expect(frames[6].chat.runId).toBe(run);
    for(const frame of frames){
      expect(frame.exit).toEqual({kind:'direct'});
      expect(frame.freebuff.headers.authorization).toBe('Bearer token');
      expect(frame.freebuff.gzip).toBe(false);
    }
  });
});

test('Freebuff catalog discovery uses the desktop exit and shares a concurrent refresh',async()=>{
  await fixture(()=>Response.json({
    protocol:1,version:'v1',issuedAt:1,refreshAt:100,rows:[{key:'m',handle:'fixture',displayName:'Model'}],
  },{headers:upstream}),async frames=>{
    freebuffState().deviceSigningEnabled=false;
    const manager=new FreebuffCatalogManager({now:()=>10});
    const account={id:'a',kind:'bearer' as const,token:'fixture',enabled:true,name:'A',addedAt:1};
    const results=await Promise.all([manager.ensureFresh(account,'direct'),manager.ensureFresh(account,'direct')]);
    expect(results.map(r=>r?.version)).toEqual(['v1','v1']);
    expect((await manager.ensureFresh(account,'direct'))?.version).toBe('v1');
    expect(frames).toHaveLength(1);
    expect(manager.has('a')).toBe(true);
    await manager.refreshIfDue(account,'direct');
    expect(frames).toHaveLength(1);
    expect(frames[0].url).toBe(host+'/api/v1/freebuff/models');
    expect(frames[0].freebuff).toEqual({operation:'catalog',gzip:false,headers:{
      authorization:'Bearer fixture','x-freebuff-catalog-protocol':'1','x-freebuff-client':'cli',
    }});
  });
});

test('native web generation streams once and refuses missing conversion or HTTP errors',async()=>{
  const first='data: {"choices":[{"delta":{"content":"first"}}]}\n\n';
  let finish!:()=>void;
  await fixture((_,i)=>{
    if(i===2)return new Response('raw',{headers:upstream});
    if(i===3)return new Response('chat moved',{headers:upstream,status:409});
    return new Response(new ReadableStream({
      start(c){
        c.enqueue(Buffer.from(first));
        finish=()=>{c.enqueue(Buffer.from('data: [DONE]\n\n'));c.close();};
      },
    }),{headers:{...upstream,'x-pg-freebuff-stream':'1'}});
  },async frames=>{
    const chat=()=>webChatResponse({cookie:'fixture=1',model:'test',content:'question',routeId:'direct',signal:AbortSignal.timeout(3000)});
    const response=await chat();
    expect(response.headers.has('x-pg-freebuff-stream')).toBe(false);
    const reader=response.body!.getReader();
    expect(new TextDecoder().decode((await reader.read()).value)).toBe(first);
    finish();
    expect(new TextDecoder().decode((await reader.read()).value)).toBe('data: [DONE]\n\n');
    expect((await reader.read()).done).toBe(true);
    await expect(chat()).rejects.toThrow('Missing native Freebuff');
    await expect(chat()).rejects.toThrow('HTTP 409: chat moved');
    expect(frames.map(f=>f.freebuff.operation)).toEqual(['webStream','webStream','webStream']);
  });
});
