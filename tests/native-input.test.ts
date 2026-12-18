import {test,expect} from 'bun:test';
import {EventEmitter} from 'node:events';
import type {ServerResponse} from 'node:http';
import {configureInput,clearInput,normalizeInput} from '../backend/native-input';

const body={model:'demo/a',messages:[{role:'user',content:'hi'}]};
const res=()=>new EventEmitter() as unknown as ServerResponse;

test('only a fixed IPv4 loopback address is accepted for normalization',()=>{
  for(const address of ['127.0.0.1:0','127.0.0.1:65536','localhost:4000','127.0.0.1:42/path','192.0.2.1:80']){
    expect(()=>configureInput(address,'test')).toThrow('conversion unavailable');
  }
});

test('bad replies cannot redirect, rewrite the requested model or silently downgrade',async()=>{
  let count=0;
  const parent=Bun.serve({hostname:'127.0.0.1',port:0,fetch(req){
    count++;
    switch(count){
      case 1:return Response.redirect(req.url,307);
      case 2:return Response.json({chat:{...body,model:'other',stream:true,stream_options:{include_usage:true}},needs:{tools:false,images:false,tokens:1}});
      case 3:return new Response('bad data');
      case 4:return Response.json({message:'bad input',type:'invalid_request_error'},{status:400});
      case 5:return new Response(null,{status:204});
      default:return new Response(null,{status:500});
    }
  }});
  try{
    configureInput('127.0.0.1:'+parent.port,'fixture');
    for(let i=0;i<3;i++)await expect(normalizeInput(body,'chat',res())).rejects.toThrow('conversion unavailable');
    await expect(normalizeInput(body,'chat',res())).rejects.toThrow('bad input');
    expect((await normalizeInput(body,'chat',res())).chat).toEqual({...body,stream:true,stream_options:{include_usage:true}});
    expect(count).toBe(5);
  }finally{clearInput();parent.stop(true);}
});

test('client disconnect cancels normalization and removes its close listener',async()=>{
  const response=res();
  const parent=Bun.serve({hostname:'127.0.0.1',port:0,async fetch(){
    response.emit('close');
    await Bun.sleep(20);
    return new Response(null,{status:204});
  }});
  try{
    configureInput('127.0.0.1:'+parent.port,'fixture');
    await expect(normalizeInput(body,'chat',response)).rejects.toThrow('cancelled');
    expect(response.listenerCount('close')).toBe(0);
  }finally{clearInput();parent.stop(true);}
});

test('uses native routing estimates and refuses invalid token counts',async()=>{
  let tokens=77;
  const parent=Bun.serve({hostname:'127.0.0.1',port:0,fetch(){
    return Response.json({
      chat:{...body,stream:true,stream_options:{include_usage:true}},
      needs:{tools:true,images:false,tokens},
    });
  }});
  try {
    configureInput('127.0.0.1:'+parent.port,'fixture');
    const result=await normalizeInput(body,'chat',res());
    expect(result.needs).toEqual({tools:true,images:false,tokens:77});
    tokens=-1;
    await expect(normalizeInput(body,'chat',res())).rejects.toThrow('conversion unavailable');
  } finally {clearInput();parent.stop(true);}
});
