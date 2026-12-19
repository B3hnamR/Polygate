import {strict as assert} from 'node:assert';
import {chatToResponsesPayload} from '../backend/providers/deepai/request';
import type {ProviderBridge} from '../backend/providers/native-transform';

export function verifyDeepaiRequests(bridge:ProviderBridge){
  const messages=[
    [],
    [{role:'system',content:'one'},{role:'developer',content:[{text:'two'},{text:'three'}]},
      {role:'user',content:'🌊'},{role:'system',content:'later'}],
    [{role:'assistant',content:'answer',tool_calls:[{id:'one',function:{name:'example',arguments:{a:1}}}]},
      {role:'tool',tool_call_id:'one',content:[{text:'ok'}]}],
    [{role:'user',content:[{type:'image_url',image_url:{url:'https://example.invalid/a'}},
      {type:'input_text',text:'vision'},{type:'input_image',image_url:'data:image/png;base64,QQ=='}]}],
    [{role:'assistant',tool_calls:[{call_id:'call-2',name:'test',function:{arguments:'{"b":2}'}}]},
      {role:'tool',id:'call-2',content:null}],
  ];
  const options=[
    {},{temperature:0,top_p:0.1,max_output_tokens:30,max_completion_tokens:40,max_tokens:50},
    {parallel_tool_calls:false,reasoning_effort:'high',max_tokens:5},
    {tools:[{type:'function',function:{name:'test',description:'help',parameters:{type:'object'}}}],
      tool_choice:{type:'function',function:{name:'test'}}},
    {tools:[{type:'web_search'}],tool_choice:'auto',max_completion_tokens:20},
  ];
  for(const rows of messages)for(const controls of options){
    const chat={messages:rows,...controls};
    assert.deepEqual(chatToResponsesPayload(chat,'fixture',bridge),chatToResponsesPayload(chat,'fixture'));
  }
  const missing={messages:[{role:'assistant',tool_calls:[{function:{name:'missing'}}]}]};
  assert.match(chatToResponsesPayload(missing,'fixture',bridge).input[0].call_id,/^call_[a-f0-9]{12}$/);
  return messages.length*options.length+1;
}
