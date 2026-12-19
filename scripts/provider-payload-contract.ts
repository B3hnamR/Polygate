import {strict as assert} from 'node:assert';
import {providerRequest} from '../backend/providers/payload';
import type {ProviderBridge} from '../backend/providers/native-transform';
import {GatewayError} from '../backend/queue';

const text=[{role:'user',content:'Hello 🌊'}];
const tools=[{type:'function',function:{name:'weather',description:'forecast'}}];
const call=(args:unknown)=>({role:'assistant',content:null,tool_calls:[
  {id:'call',function:{name:'weather',arguments:args}},
]});
const chats=[
  {messages:text},
  {messages:text,max_tokens:25,max_completion_tokens:75,stream_options:{custom:true}},
  {messages:text,max_tokens:0,temperature:0,top_p:0,stop:'end',reasoning_effort:'none'},
  {messages:text,stop:['one','two'],thinking:{type:'disabled'}},
  {messages:[{role:'system',content:'short'},{role:'developer',content:'no markdown'},...text,...text]},
  {messages:[{role:'user',content:['text',{type:'input_text',text:'two'},
    {type:'image_url',image_url:'data:image/png;base64,QQ=='},
    {type:'image_url',image_url:{url:'https://example.invalid/a.png'}}]}]},
  ...['{"city":"Rome"}','[1,2]','true','null','',{},'{'].map(args=>({
    messages:[call(args),{role:'tool',tool_call_id:'call',content:''},...text],tools,tool_choice:'required',
  })),
  {messages:text,tools,tool_choice:{function:{name:'weather'}}},
  {messages:text,response_format:{type:'json_object'}},
  {messages:[{role:'user',content:[{type:'audio'}]}]},
];

function result(req:Parameters<typeof providerRequest>[0],bridge?:ProviderBridge){
  try{return JSON.parse(JSON.stringify(providerRequest(req,bridge)));}
  catch(error){
    if(!(error instanceof GatewayError)||error.status!==400)throw error;
    return {error:error.message};
  }
}

export function verifyProviderPayload(bridge:ProviderBridge){
  let checked=0;
  for(const chat of chats){
    const qwen={kind:'qwenwork' as const,model:'qwen4-max',reasoning:true,toggle:true,effort:'high'};
    for(const mode of [{kind:'workbuddy' as const,model:'global:demo:v1'},
      {...qwen,messages:false},{...qwen,messages:true}]){
      const req={...mode,chat,maxOutput:50};
      assert.deepEqual(result(req,bridge),result(req));
      checked++;
    }
  }
  return checked;
}
