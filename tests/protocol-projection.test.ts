import {needsOf} from '../backend/plan';
import {configureInput,clearInput} from '../backend/native-input';
import {toChat,type Protocol} from '../backend/protocols';
import { test, expect, beforeAll, afterAll } from 'bun:test';
import { preserveTestState } from './setup';
import { startGateway } from '../backend/main';
import { settings, models } from '../backend/state';

const restore = preserveTestState();
const old = process.env.POLYGATE_V2_PROJECTION;
const marker = 'synthetic-parent';
let gateway: Awaited<ReturnType<typeof startGateway>>;
let fail = false;
let leaked = false;
const upstream = Bun.serve({hostname:'127.0.0.1',port:0,fetch(req) {
  leaked ||= req.headers.has('x-pg-projection');
  if (new URL(req.url).pathname.endsWith('/models')) return Response.json({data:[]});
  if (fail) return Response.json({error:{message:'fixture error'}},{status:400});
  return Response.json({id:'chatcmpl-demo',created:123,choices:[{index:0,
    message:{role:'assistant',content:'hi 🌊'},finish_reason:'stop'}],
    usage:{prompt_tokens:2,completion_tokens:3,total_tokens:5}});
}});

beforeAll(async () => {
  process.env.POLYGATE_V2_PROJECTION = marker;
  models.clear();
  settings.enabled = true;
  settings.retries = 0;
  settings.providers = [{id:'demo',kind:'openai',name:'Demo',enabled:true,
    routeId:'direct',baseUrl:'http://127.0.0.1:'+upstream.port+'/v1',models:[],apiKey:''}];
  settings.routes = [{id:'direct',kind:'direct',name:'Direct',enabled:true,url:'',models:[]}];
  models.set('demo/a',{id:'demo/a',providerId:'demo',upstreamId:'a',name:'a',context:0,output:0,
    tools:true,reasoning:false,state:'available',priority:1,score:50,latency:0,
    cooldownUntil:0,failCount:0,checkedAt:0,error:''});
  gateway = await startGateway(0);
});

afterAll(async () => {
  if (old === undefined) delete process.env.POLYGATE_V2_PROJECTION;
  else process.env.POLYGATE_V2_PROJECTION = old;
  try { await gateway?.close(); } finally { upstream.stop(true); restore(); }
});

function post(path:string, project=marker, stream=false, key=settings.keys[0].value) {
  return fetch('http://127.0.0.1:'+gateway.port+'/v1/'+path,{method:'POST',
    headers:{authorization:'Bearer '+key,'x-pg-projection':project,'content-type':'application/json'},
    body:JSON.stringify({model:'demo/a',prompt:'hi',input:'hi',stream,max_tokens:50,
      messages:[{role:'user',content:'hi'}]})});
}

test('the private parent marker cannot bypass client authentication',async()=>{
  const r=await post('responses',marker,false,'not-a-key');
  expect(r.status).toBe(401);
  expect(r.headers.has('x-pg-reply')).toBe(false);
  await r.text();
});

test('only collected conversions use the private envelope',async()=>{
  for (const path of ['responses','messages','completions']) {
    const r=await post(path);
    expect(r.status).toBe(200);
    expect(r.headers.get('x-pg-reply')).toBe('collected');
    const data:any=await r.json();
    expect(data.model).toBe('demo/a');
    expect(data.chat.choices[0].message.content).toBe('hi 🌊');
    expect(data.chat.usage.completion_tokens).toBe(3);
  }
  const ordinary=await post('responses','wrong');
  expect(ordinary.headers.has('x-pg-reply')).toBe(false);
  expect((await ordinary.json() as any).object).toBe('response');
  const chat=await post('chat/completions');
  expect(chat.headers.has('x-pg-reply')).toBe(false);
  expect((await chat.json() as any).choices.length).toBe(1);
  expect(leaked).toBe(false);
});

test('stream projection carries chat deltas, model identity and terminal framing',async()=>{
  const r=await post('completions',marker,true);
  expect(r.headers.get('x-pg-reply')).toBe('completion-stream');
  expect(r.headers.get('x-polygate-model')).toBe('demo/a');
  const text=await r.text();
  expect(text).toContain('"delta"');
  expect(text).toContain('hi 🌊');
  expect(text).toContain('[DONE]');
});

test('Responses and Anthropic hand off only authenticated chat deltas',async()=>{
  for (const [path,projection,event] of [
    ['messages','message-stream','message_start'],
    ['responses','response-stream','response.created'],
  ]) {
    const reply=await post(path,marker,true);
    expect(reply.headers.get('x-pg-reply')).toBe(projection);
    expect(reply.headers.get('x-polygate-model')).toBe('demo/a');
    const data=await reply.text();
    expect(data).toContain('"delta"');
    expect(data).toContain('[DONE]');
    expect(data).not.toContain('event: '+event);
    const ordinary=await post(path,'forged',true);
    expect(ordinary.headers.has('x-pg-reply')).toBe(false);
    expect(await ordinary.text()).toContain('event: '+event);
  }
  expect(leaked).toBe(false);
});

test('input conversion runs after authentication and body limits, and copies no client headers',async()=>{
  const paths:string[]=[];
  let wrongHeaders=false;
  const parent=Bun.serve({hostname:'127.0.0.1',port:0,async fetch(req){
    const path=new URL(req.url).pathname;
    paths.push(path);
    wrongHeaders ||= req.headers.get('x-pg-input')!=='fixture-input' ||
      req.headers.has('authorization') || req.headers.has('x-pg-projection');
    const body=await req.json();
    const chat=toChat(body,path.split('/').pop() as Protocol);
    return Response.json({chat,needs:needsOf(chat)});
  }});
  try {
    configureInput('127.0.0.1:'+parent.port,'fixture-input');
    const denied=await post('responses',marker,false,'invalid');
    expect(denied.status).toBe(401);
    await denied.text();
    const large=await fetch('http://127.0.0.1:'+gateway.port+'/v1/completions',{
      method:'POST',headers:{authorization:'Bearer '+settings.keys[0].value,'content-type':'application/json'},
      body:JSON.stringify({model:'demo/a',prompt:'a'.repeat(8*1024*1024)})});
    expect(large.status).toBe(413);
    await large.text();
    expect(paths.length).toBe(0);
    for(const path of ['chat/completions','completions','responses','messages']){
      const r=await post(path);
      expect(r.status).toBe(200);
      await r.text();
    }
    expect(paths).toEqual(['chat','completions','responses','anthropic'].map(p=>'/_v2/normalize/'+p));
    expect(wrongHeaders).toBe(false);
  } finally {clearInput();parent.stop(true);}
});

test('provider failures keep their original error response',async()=>{
  fail=true;
  try {
    const r=await post('messages');
    expect(r.status).toBe(400);
    expect(r.headers.has('x-pg-reply')).toBe(false);
    expect((await r.json() as any).type).toBe('error');
  } finally {fail=false;}
});
