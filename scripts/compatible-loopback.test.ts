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
