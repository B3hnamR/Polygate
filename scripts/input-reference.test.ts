import {EventEmitter} from 'node:events';
import type {ServerResponse} from 'node:http';
import {configureInput,clearInput,normalizeInput} from '../backend/native-input';
import {needsOf} from '../backend/plan';
import {test,expect} from 'bun:test';
import {toChat,type Protocol} from '../backend/protocols';
import * as adapters from '../vendor/protocols/adapters.mjs';

const model='demo/a';
const message={role:'user',content:'hi 🌊'};
const schema={type:'object',properties:{x:{type:'string'}}};
const picture={type:'image',source:{type:'base64',media_type:'image/png',data:'AA=='}};
const responseImage={type:'input_image',image_url:'data:image/png;base64,AA==',detail:'low'};
const vectors:[Protocol,object][]=[
  ['chat',{model,messages:[message],n:2,stream:false,stream_options:{include_usage:false},custom:1}],
  ['chat',{model,messages:[]}],['chat',{messages:[message]}],
  ['completions',{model,prompt:'hi',max_tokens:5,echo:true}],
  ['completions',{model,prompt:''}],['completions',{model,prompt:['invalid']}],
  ['anthropic',{model,messages:[message],system:[{text:'first'},'second'],temperature:0,top_p:0.2,
    max_tokens:'10',stop_sequences:['1','2','3','4','5'],tools:[{name:'read',input_schema:schema}],
    tool_choice:{type:'tool',name:'read',disable_parallel_tool_use:true}}],
  ['anthropic',{model,system:'system',messages:[{role:'assistant',content:[{type:'text',text:'calling'},
    {type:'tool_use',id:'a',name:'read',input:{z:3,a:2}}]},
    {role:'user',content:[{type:'text',text:'before'},{type:'tool_result',tool_use_id:'a',content:[picture]},
      {type:'text',text:'after'},picture]}]}],
  ['anthropic',{model,messages:[{role:'user',content:[{type:'image',source:{type:'url',url:'https://example.invalid/i'}}]}],tool_choice:{type:'any'}}],
  ['anthropic',{model,messages:[]}],['anthropic',{model,messages:[message],max_tokens:0}],
  ['anthropic',{model,messages:[message],tool_choice:{type:'tool'}}],
  ['responses',{model,input:'hello',instructions:'sys',max_output_tokens:'12',parallel_tool_calls:false,
    text:{format:{type:'json_schema',name:'demo',schema,strict:false}},tools:[{type:'function',name:'read',parameters:schema}],
    tool_choice:{type:'function',name:'read'}}],
  ['responses',{model,input:[{type:'message',role:'user',content:['text',responseImage,{type:'input_file',file_id:'file_1'}]},
    {type:'function_call',name:'a',call_id:'1',arguments:{z:1,b:2}},
    {type:'reasoning'}, {type:'function_call',name:'b',call_id:'2',arguments:'{}'},
    {type:'function_call_output',call_id:'1',output:['hi',responseImage,{type:'input_text',text:'end'}]},
    {type:'function_call_output',call_id:'2',output:'yes'}]}],
  ['responses',{model,input:[message],text:{format:{type:'json_object'}},tool_choice:'auto'}],
  ['responses',{model,input:'hi',previous_response_id:'old'}],
  ['responses',{model,input:[{role:'system',content:'system only'}]}],
  ['responses',{model,input:'hi',max_output_tokens:-2}],
  ['responses',{model,input:[{role:'user',content:[{type:'input_image',file_id:'x'}]}]}],
  ['responses',{model,input:[{role:'user',content:[{type:'input_file',file_url:'https://example.invalid/file'}]}]}],
  ['responses',{model,input:'hi',text:{format:{type:'json_schema'}}}],
  ['responses',{model,input:[{role:'user',content:[{type:'unrecognized'}]}]}],
];

test('reference request normalization and errors for every wire format',async()=>{
  const prior=adapters.config.agentPreamble;
  adapters.config.agentPreamble='off'; // Optional preamble is applied by the worker.
  try{
    const cases=vectors.map(([kind,body])=>{
      try{const chat=toChat(body,kind);return {kind,body,expected:{chat,needs:needsOf(chat)},status:200};}
      catch(e:any){return {kind,body,expected:{type:e.type,message:e.message},status:e.status};}
    });
    expect(cases).toHaveLength(22);
    for(const c of cases){
      expect([200,400]).toContain(c.status);
      if(c.status===200){
        expect(c.expected).toMatchObject({chat:{model,stream:true,stream_options:{include_usage:true}}});
        expect(typeof (c.expected as {needs:{tokens:number}}).needs.tokens).toBe('number');
      }
      else expect((c.expected as {message:string}).message.length).toBeGreaterThan(0);
    }
    expect(cases.filter(c=>c.status===200)).toHaveLength(8);
    if(process.env.PG_PARITY_DIR) await Bun.write(process.env.PG_PARITY_DIR+'/inputs.json',JSON.stringify(cases));
  }finally{adapters.config.agentPreamble=prior;}
});

if(process.env.PG_INPUT_TEST_PARENT) test('real worker adapter against isolated Axum listener',async()=>{
  const prior=adapters.config.agentPreamble;
  adapters.config.agentPreamble='off';
  configureInput(process.env.PG_INPUT_TEST_PARENT!,'synthetic-input');
  try{
    await Promise.all(vectors.map(async ([kind,body])=>{
      const response=new EventEmitter() as unknown as ServerResponse;
      let chat;
      try {chat=toChat(body,kind);}
      catch(e:any){
        await expect(normalizeInput(body,kind,response)).rejects.toMatchObject({
          message:e.message,status:e.status,type:e.type,
        });
        return;
      }
      const result=await normalizeInput(body,kind,response);
      expect(result).toEqual({chat,needs:needsOf(chat)});
      expect(response.listenerCount('close')).toBe(0);
    }));
    adapters.config.agentPreamble='fixture preamble';
    const body={model,system:'client',messages:[message]};
    const chat=toChat(body,'anthropic');
    const result=await normalizeInput(body,'anthropic',new EventEmitter() as unknown as ServerResponse);
    expect(result).toEqual({chat,needs:needsOf(chat)});
  }finally{clearInput();adapters.config.agentPreamble=prior;}
});
