import {afterAll,expect,test} from 'bun:test';
import {providerChat} from '../backend/providers';
import {preserveTestState} from './setup';
import type {Provider,Model} from '../backend/types';
import {chatPayload} from '../backend/providers/openai/payload';
import {referenceLimit} from '../backend/providers/openai/policy';
import {verifyChat} from '../scripts/chat-contract';

const restore=preserveTestState();
const calls:any[]=[];
const server=Bun.serve({port:0,hostname:'127.0.0.1',async fetch(request){
  const payload:any=await request.json();
  calls.push({path:new URL(request.url).pathname,auth:request.headers.get('authorization'),payload});
  if(payload.max_tokens>4096)return Response.json({
    error:{message:'max_tokens maximum is 4096'},usage:{prompt_tokens:7},
  },{status:400});
  return new Response('data: [DONE]\n\n',{headers:{'content-type':'text/event-stream'}});
}});
const p:Provider={kind:'openai',id:'local-chat',name:'test',enabled:true,models:[],routeId:'direct',
  baseUrl:'http://127.0.0.1:'+server.port+'/v1/',apiKey:'synthetic'};
const model:Model={id:p.id+'/test',providerId:p.id,upstreamId:'actual',name:'test',context:8192,output:0,
  tools:true,reasoning:false,state:'available',latency:0,score:50,priority:100,failCount:0,cooldownUntil:0,checkedAt:0,error:''};
afterAll(()=>{server.stop(true);restore();});

test('compatible retry accounts for both attempts and keeps streaming upstream',async()=>{
  const body={model:'alias',stream:false,messages:[{role:'user',content:'Hello'}],max_tokens:8000};
  const events:unknown[]=[];
  const response=await providerChat(p,model,body,new AbortController().signal,'direct','session','test',{
    before(payload){events.push(payload.max_tokens);},failed(usage){events.push(usage);},
  });
  expect(await response.text()).toBe('data: [DONE]\n\n');
  expect(events).toEqual([8000,{prompt_tokens:7},4096]);
  expect(calls).toEqual([8000,4096].map(max_tokens=>({path:'/v1/chat/completions',auth:'Bearer synthetic',
    payload:{...body,model:'actual',stream:true,max_tokens}})));
  expect(body.stream).toBe(false);
  expect(body.max_tokens).toBe(8000);
  expect(model.output).toBe(4096);
});

test('cancellation during reservation prevents transport',async()=>{
  const count=calls.length;
  const controller=new AbortController();
  await expect(providerChat(p,model,{messages:[]},controller.signal,'direct','session','test',{
    before(){controller.abort(Error('cancelled'));},failed(){throw Error('unexpected refusal');},
  })).rejects.toThrow('cancelled');
  expect(calls.length).toBe(count);
});

test('exercise the worker side of the native formatter contract',()=>{
  verifyChat((input,output)=>{
    const [model,body]=JSON.parse(input.toString());
    return output.write(JSON.stringify({...body,model,stream:true}));
  },referenceLimit);
  expect(referenceLimit(32000,16384,1)).toBe(16384);
  expect(referenceLimit(256,0,1)).toBe(0);
  expect(referenceLimit(257,0,1)).toBe(256);
  expect(referenceLimit(32000,0,1)).toBe(8192);
  for(const length of [0,-1,1,1e9,NaN]){
    expect(()=>chatPayload('test',{},()=>length)).toThrow('conversion failed');
  }
});
