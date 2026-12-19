import {strict as assert} from 'node:assert';
import {convertMessages} from '../backend/providers/messages-stream';
import type {ProviderBridge} from '../backend/providers/native-transform';

const start={type:'message_start',message:{id:'fixture',usage:{input_tokens:4,cache_read_input_tokens:2,cache_creation_input_tokens:3}}};
const stop={type:'message_stop'};
const delta=(type:string,data:object,index=0)=>({type:'content_block_delta',index,delta:{type,...data}});
const tool=(index:number,input:object={})=>({type:'content_block_start',index,content_block:{type:'tool_use',id:'t'+index,name:'f',input}});
const close=(index:number)=>({type:'content_block_stop',index});
const finish=(stop_reason:string)=>({type:'message_delta',usage:{output_tokens:2,thinking_tokens:1},delta:{stop_reason}});
const cases=[
  [start,{type:'ping'},delta('text_delta',{text:'Hello 🌊'}),finish('end_turn'),stop],
  [start,{type:'content_block_start',content_block:{thinking:'start'}},delta('thinking_delta',{thinking:'more'}),finish('max_tokens'),stop],
  [start,tool(4),tool(8),delta('input_json_delta',{partial_json:'{"a":'},4),close(8),
    delta('input_json_delta',{partial_json:'1}'},4),close(4),finish('tool_use'),stop],
  [start,tool(1,{name:'test'}),close(1),finish('refusal'),stop],
  [start,{type:'message_delta',usage:{output_tokens:-1}},stop],
  [start,{type:'error',error:{code:1305,message:'busy'}}],
  [{error:{type:'api_error'}}],
  [start,{type:'error',error:{type:'invalid_request_error',message:'bad input'}}],
  [start,delta('text_delta',{text:'cut'})],
];

async function read(events:object[],size:number,usage:boolean,bridge?:ProviderBridge){
  const bytes=Buffer.from(events.map(e=>'data: '+JSON.stringify(e)+'\r\n\r\n').join(''));
  let offset=0,done=0;
  const source=new ReadableStream<Uint8Array>({pull(c){
    if(offset>=bytes.length){c.close();return;}
    c.enqueue(bytes.subarray(offset,offset+size));offset+=size;
  }});
  const result=convertMessages(source,'fixture',()=>done++,usage,'QwenWork',bridge);
  let text:string;
  try{text=await new Response(result).text();}
  catch(error:any){assert.equal(done,1);return {error:error.message,retryable:error.retryable};}
  assert.equal(done,1);
  assert.ok(text.endsWith('data: [DONE]\n\n'));
  return text.trim().split('\n\n').slice(0,-1).map(frame=>{
    const row=JSON.parse(frame.slice(6));delete row.created;return row;
  });
}

export async function verifyMessageStreams(bridge:ProviderBridge){
  let checked=0;
  for(const events of cases)for(const size of [1,17,4096])for(const usage of [true,false]){
    assert.deepEqual(await read(events,size,usage,bridge),await read(events,size,usage));
    checked++;
  }
  return checked;
}
