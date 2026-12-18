import {test, expect} from 'bun:test';
import {EventEmitter} from 'node:events';
import type {IncomingMessage,ServerResponse} from 'node:http';
import {stream, type Protocol} from '../backend/protocols';

const delta=(delta:object,finish_reason:string|null=null)=>({choices:[{index:0,delta,finish_reason}]});
const tool=(index:number,name:string,args:string,id?:string)=>delta({
  tool_calls:[{index,id,function:{name,arguments:args}}],
});
const samples=[
  [delta({content:'Hi 🌊',reasoning_content:'thought'}),delta({content:'!'},'stop'),
    {choices:[],usage:{prompt_tokens:2,completion_tokens:3}}],
  [delta({reasoning:'thinking'}),delta({content:'limited'},'length')],
  [tool(0,'read','{"a":','call_1'),tool(1,'list','{}','call_2'),delta({content:'middle'}),
    tool(0,'','1}'),delta({},'tool_calls')],
  [tool(0,'sea','{'),delta({content:'later'}),tool(0,'rch','}','call_late'),delta({},'tool_calls')],
  [tool(1,'','{}'),delta({},'tool_calls')],
  [delta({content:'partial'},'content_filter')],
  [delta({content:'cut'}),{error:{type:'provider_error',message:'fixture failure'}}],
  [delta({})],
];

async function relay(protocol:Protocol,body:string) {
  let result='';
  const res=Object.assign(new EventEmitter(),{
    writeHead(){},write(part:string){result+=part;return true;},end(){},
  });
  const response=new Response(body,{headers:{'content-type':'text/event-stream'}});
  await stream({} as IncomingMessage,res as unknown as ServerResponse,response,protocol,'demo/a');
  return result;
}

test('capture adapter events and the corresponding worker chat stream', async()=>{
  const cases=[];
  for(const sample of samples){
    const body=sample.map(d=>'data: '+JSON.stringify(d)+'\n\n').join('')+'data: [DONE]\n\n';
    const input=await relay('chat',body);
    for(const protocol of ['anthropic','responses'] as const){
      const expected=await relay(protocol,body);
      expect(expected).toContain(protocol==='anthropic'?'event: message_start':'event: response.created');
      expect(expected).toContain(sample.some(d=>'error' in d)?'event: error':
        protocol==='anthropic'?'event: message_stop':sample.some(d=>'choices' in d && d.choices.some(c=>['length','content_filter'].includes(c.finish_reason??'')))?'event: response.incomplete':'event: response.completed');
      cases.push({input,expected,path:protocol==='anthropic'?'/v1/messages':'/v1/responses'});
    }
  }
  expect(cases).toHaveLength(16);
  if(process.env.PG_PARITY_DIR) await Bun.write(process.env.PG_PARITY_DIR+'/streams.json',JSON.stringify(cases));
});
