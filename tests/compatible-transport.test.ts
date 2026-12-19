import {deepaiFetch} from '../backend/providers/deepai/pool';
import {pooledChat} from '../backend/providers/native-transport';
import {viaDeepaiCleanPool} from '../backend/transport';
import {proxyFetch} from '../backend/routing/selected-fetch';
import {settings} from '../backend/state';
import {test,expect} from 'bun:test';
import {gzipSync} from 'node:zlib';
import {configureInput,clearInput} from '../backend/native-parent';
import {compatibleFetch} from '../backend/providers/openai/transport';

const api='http://127.0.0.1:1/v1';
const headers={'x-pg-upstream':'1'};
async function fixture(handler:(r:Request)=>Promise<Response>,check:()=>Promise<void>){
  const server=Bun.serve({hostname:'127.0.0.1',port:0,fetch:handler});
  configureInput('127.0.0.1:'+server.port,'synthetic',true);
  try{await check();}finally{clearInput();server.stop(true);}
}

test('direct compatible chat streams before completion and preserves the exact wire payload',async()=>{
  let end!:()=>void;
  let received:any;
  await fixture(async req=>{
    received=[req.headers.get('x-pg-input'),new URL(req.url).pathname,await req.text()];
    return new Response(new ReadableStream({
      start(c){
        c.enqueue(new TextEncoder().encode('first'));
        end=()=>{c.enqueue(new TextEncoder().encode('last'));c.close();};
      }
    }),{headers});
  },async()=>{
    const url=api+'/chat/completions';
    const result=await compatibleFetch(url,'demo','direct',AbortSignal.timeout(3000),'{"x":2.00}');
    expect(received).toEqual(['synthetic','/_v2/compatible','{"exit":{"kind":"direct"},"url":"'+url+'","token":"demo","chat":{"x":2.00}}']);
    expect(result.headers.has('x-pg-upstream')).toBe(false);
    const reader=result.body!.getReader();
    expect(new TextDecoder().decode((await reader.read()).value)).toBe('first');
    end();
    expect(new TextDecoder().decode((await reader.read()).value)).toBe('last');
    expect((await reader.read()).done).toBe(true);
  });
});

test('direct model list distinguishes HTTP failures from parent failures without replay',async()=>{
  let calls=0;
  await fixture(async req=>{
    calls++;
    const data:any=await req.json();
    if(data.chat||data.token||!data.url.endsWith('/models'))throw Error('wrong envelope');
    if(calls===1)return new Response(gzipSync('limit'),{status:429,headers:{...headers,'retry-after':'9','content-encoding':'gzip'}});
    return new Response('internal failure',{status:502});
  },async()=>{
    const send=()=>compatibleFetch(api+'/models',undefined,'direct',AbortSignal.timeout(2000));
    const reply=await send();
    expect(reply.status).toBe(429);
    expect(reply.headers.get('retry-after')).toBe('9');
    expect(await reply.text()).toBe('limit');
    await expect(send()).rejects.toThrow('connection failed');
    expect(calls).toBe(2);
  });
});

test('abort interrupts an open stream and a missing route never goes direct',async()=>{
  let calls=0;
  await fixture(async ()=>{
    calls++;
    return new Response(new ReadableStream({start(c){c.enqueue(new Uint8Array([42]));}}),{headers});
  },async()=>{
    const cancel=new AbortController();
    await expect(compatibleFetch('https://example.invalid/models',undefined,'does-not-exist',cancel.signal)).rejects.toThrow();
    expect(calls).toBe(0);
    const result=await compatibleFetch(api+'/models',undefined,'direct',cancel.signal);
    const reader=result.body!.getReader();
    expect((await reader.read()).value?.[0]).toBe(42);
    const pending=reader.read();
    cancel.abort();
    await expect(pending).rejects.toThrow();
    expect(calls).toBe(1);
  });
},4000);

test('explicit proxy is mandatory for each attempt, including a failed callback',async()=>{
  const selected={id:'fixture-proxy',name:'test',kind:'proxy' as const,enabled:true,url:'http://127.0.0.1:1234',models:[]};
  const previous=settings.routes;
  const seen:any[]=[];
  settings.routes=[...previous,selected];
  try{
    await fixture(async req=>{
      seen.push(await req.json());
      return seen.length===1?new Response('ok',{headers}):new Response('unavailable',{status:502});
    },async()=>{
      const url='https://example.invalid/v1/models';
      const send=()=>compatibleFetch(url,'fixture',selected.id,AbortSignal.timeout(2000));
      expect(await (await send()).text()).toBe('ok');
      await expect(send()).rejects.toThrow('connection failed');
      const request={exit:{kind:'proxy',url:selected.url},url,token:'fixture'};
      expect(seen).toEqual([request,request]);
      selected.url='';
      await expect(send()).rejects.toThrow('no proxy URL');
      expect(seen.length).toBe(2);
    });
  }finally{settings.routes=previous;}
});

test('proxy dispatch rejects missing exits and already cancelled attempts before sending',()=>{
  let sends=0;
  const send=async()=>{sends++;return new Response();};
  expect(()=>proxyFetch(api,{},send,'')).toThrow('Missing selected proxy URL');
  expect(()=>proxyFetch(api,{},send,'http://127.0.0.1:1234')).toThrow('Missing compatible attempt signal');
  expect(()=>proxyFetch(api,{signal:AbortSignal.abort()},send,'http://127.0.0.1:1234')).toThrow();
  expect(sends).toBe(0);
});

test('finishing a proxy header timeout does not disconnect streaming caller cancellation',async()=>{
  const caller=new AbortController();
  const route={id:'fixture',kind:'proxy' as const,name:'fixture',url:'',enabled:true,models:[],poolUrls:['http://127.0.0.1:1234']};
  let active:AbortSignal|undefined;
  const result=await viaDeepaiCleanPool(route,api+'/models',{signal:caller.signal},true,25,async(exit,signal)=>{
    expect(exit.kind).toBe('proxy');
    active=signal;
    return new Response('ok');
  });
  await Bun.sleep(45);
  expect(active?.aborted).toBe(false);
  caller.abort();
  expect(active?.aborted).toBe(true);
  await result.body?.cancel();
});

test('compatible relay keeps relay credentials separate and reports redirects without following',async()=>{
  const selected={id:'fixture-relay',name:'test',kind:'relay' as const,enabled:true,url:'http://127.0.0.1:1234/relay',models:[],token:'fixture-relay-key'};
  const previous=settings.routes;
  const seen:any[]=[];
  settings.routes=[...previous,selected];
  try{
    await fixture(async req=>{
      seen.push(await req.json());
      return new Response(null,{status:307,headers:{...headers,location:'https://other.invalid/new'}});
    },async()=>{
      const url='https://example.invalid/v1/models';
      await expect(compatibleFetch(url,'fixture',selected.id,AbortSignal.timeout(2000))).rejects.toThrow('redirected');
      expect(seen).toEqual([{exit:{kind:'relay',url:selected.url,key:selected.token},url,token:'fixture'}]);
    });
  }finally{settings.routes=previous;}
});

test('pooled chat sends only the selected provider envelope and preserves streamed errors',async()=>{
  const seen:any[]=[];
  await fixture(async req=>{
    const body:any=await req.json();
    seen.push([req.headers.has('authorization'),body]);
    return new Response('provider refusal',{headers,status:400});
  },async()=>{
    for(const kind of ['workbuddy','qwenwork'] as const){
      const url=api+(kind==='qwenwork'?'/messages':'/chat/completions');
      const fields={authorization:'Bearer fixture','content-type':'application/json'};
      const chat={messages:[],model:'example',stream:true};
      const response=await pooledChat(kind,url,'direct',AbortSignal.timeout(2000),fields,chat);
      expect(response.status).toBe(400);
      expect(await response.text()).toBe('provider refusal');
      expect(seen.pop()).toEqual([false,{exit:{kind:'direct'},url,provider:{kind,headers:fields},chat}]);
    }
  });
});

test('DeepAI generation preserves serialized input and converts manual redirects to auth errors',async()=>{
  const seen:string[]=[];
  const raw='{"model":"demo","temperature":0.0,"messages":[]}';
  await fixture(async req=>{
    expect(req.headers.has('api-key')).toBe(false);
    seen.push(await req.text());
    return new Response(null,{status:307,headers:{...headers,location:'https://other.invalid/new'}});
  },async()=>{
    for(const suffix of ['responses','chat/completions']){
      const url='https://example.invalid/deepai_code/'+suffix;
      const fields={'content-type':'application/json','api-key':'synthetic'};
      const reply=await deepaiFetch(url,{method:'POST',headers:fields,body:raw,signal:AbortSignal.timeout(2000)},'direct');
      expect(reply.status).toBe(401);
      expect(seen).toHaveLength(1);
      const envelope=seen.pop()!;
      expect(envelope).toContain(raw);
      expect(JSON.parse(envelope)).toEqual({exit:{kind:'direct'},url,provider:{kind:'deepai',headers:fields},chat:JSON.parse(raw)});
    }
  });
});
