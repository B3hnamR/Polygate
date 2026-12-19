import {clientHeaders} from '../backend/providers/zai/pool';
import {deepaiFetch} from '../backend/providers/deepai/pool';
import {pooledChat} from '../backend/providers/native-transport';
// Run by the ignored input_loopback test with a real, isolated Axum parent.
import {expect,test} from 'bun:test';
import {clearInput,configureInput} from '../backend/native-parent';
import {compatibleFetch} from '../backend/providers/openai/transport';

test.if(!!process.env.PG_INPUT_TEST_PARENT)('native discovery and chat preserve upstream boundaries',async()=>{
  const seen:string[]=[];
  const other=Bun.serve({hostname:'127.0.0.1',port:0,fetch(req){
    seen.push('other:'+String(req.headers.has('authorization')));
    return Response.json({data:[{id:'one'}]});
  }});
  const provider=Bun.serve({hostname:'127.0.0.1',port:0,async fetch(req){
    const path=new URL(req.url).pathname;
    seen.push([req.method,path,req.headers.get('authorization'),req.headers.has('x-pg-input')].join(' '));
    if(path==='/models')return Response.redirect('http://127.0.0.1:'+other.port+'/models',302);
    if(path==='/redirect/chat/completions')return Response.redirect('http://127.0.0.1:'+other.port+'/chat/completions',307);
    seen.push(await req.text());
    return new Response('data: hello 🌊\n\ndata: [DONE]\n\n',{headers:{'content-type':'text/event-stream'}});
  }});
  try{
    configureInput(process.env.PG_INPUT_TEST_PARENT!,'synthetic-input',true);
    const send=(path:string,body?:string)=>compatibleFetch('http://127.0.0.1:'+provider.port+path,'fixture','direct',AbortSignal.timeout(3000),body);
    expect(await (await send('/models')).json()).toEqual({data:[{id:'one'}]});
    const body='{"model":"one","stream":true,"temperature":0.50}';
    const result=await send('/chat/completions',body);
    expect(await result.text()).toBe('data: hello 🌊\n\ndata: [DONE]\n\n');
    await expect(send('/redirect/chat/completions',body)).rejects.toThrow('connection failed');
    expect(seen).toEqual(['GET /models Bearer fixture false','other:false',
      'POST /chat/completions Bearer fixture false',body,'POST /redirect/chat/completions Bearer fixture false']);
  }finally{clearInput();provider.stop(true);other.stop(true);}
});

test.if(!!process.env.PG_INPUT_TEST_PARENT)('native provider streaming keeps private headers out and rejects redirects',async()=>{
  const seen:any[]=[];
  const provider=Bun.serve({hostname:'127.0.0.1',port:0,async fetch(req){
    const path=new URL(req.url).pathname;
    seen.push([path,req.headers.get('authorization'),req.headers.has('x-pg-input'),await req.json()]);
    if(path.startsWith('/redirect'))return Response.redirect(req.url,307);
    return new Response('data: ok\n\n',{headers:{'content-type':'text/event-stream'}});
  }});
  try{
    configureInput(process.env.PG_INPUT_TEST_PARENT!,'synthetic-input',true);
    const origin='http://127.0.0.1:'+provider.port;
    const chat={messages:[],model:'demo',stream:true};
    const send=(kind:'workbuddy'|'qwenwork'|'zai',path:string,extra:Record<string,string>={})=>
      pooledChat(kind,origin+path,'direct',AbortSignal.timeout(2000),
        {authorization:'Bearer demo','content-type':'application/json',...extra},chat);
    for(const [kind,path] of [['workbuddy','/v2/chat/completions'],['qwenwork','/v1/messages'],['qwenwork','/v1/chat/completions']] as const){
      expect(await (await send(kind,path)).text()).toBe('data: ok\n\n');
      expect(seen.pop()).toEqual([path,'Bearer demo',false,chat]);
    }
    const messages='/zcode-plan/anthropic/v1/messages';
    const fields=clientHeaders('demo','fixture',false);
    expect(await (await send('zai',messages,fields)).text()).toBe('data: ok\n\n');
    expect(seen.pop()).toEqual([messages,'Bearer demo',false,chat]);
    await expect(send('zai','/v1/messages',fields)).rejects.toThrow();
    await expect(send('zai',messages,{...fields,'x-device-mid':'billing-only'})).rejects.toThrow();
    await expect(send('qwenwork','/v1/messages',{'x-pg-input':'bad'})).rejects.toThrow();
    expect(seen).toHaveLength(0);
    await expect(send('workbuddy','/redirect/v2/chat/completions')).rejects.toThrow();
    expect(seen).toHaveLength(1);
  }finally{clearInput();provider.stop(true);}
});

test.if(!!process.env.PG_INPUT_TEST_PARENT)('DeepAI returns login redirects without replaying the key',async()=>{
  const seen:any[]=[];
  const provider=Bun.serve({hostname:'127.0.0.1',port:0,async fetch(req){
    const path=new URL(req.url).pathname;
    seen.push([path,req.headers.get('api-key'),req.headers.has('x-pg-input'),await req.text()]);
    return Response.redirect(new URL('/login',req.url).href,307);
  }});
  try{
    configureInput(process.env.PG_INPUT_TEST_PARENT!,'synthetic-input',true);
    const origin='http://127.0.0.1:'+provider.port;
    const body='{"messages":[],"temperature":0.0}';
    for(const path of ['/deepai_code/responses','/deepai_code/chat/completions']){
      const reply=await deepaiFetch(origin+path,{method:'POST',body,signal:AbortSignal.timeout(2000),
        headers:{'api-key':'fixture','content-type':'application/json'}},'direct');
      expect(reply.status).toBe(401);
      expect(seen.splice(0)).toEqual([[path,'fixture',false,body]]);
    }
  }finally{clearInput();provider.stop(true);}
});
