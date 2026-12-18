import {test, expect} from 'bun:test';
import {fromChat} from '../backend/protocols';

test('export deterministic collected replies from the standalone adapters',async()=>{
  const model='demo/model';
  const samples = [
    {content:'hello 🌊'},
    {content:['one',{text:'two'},{input_text:'three'}],reasoning:'thinking'},
    {content:'',reasoning_content:'thought',reasoning:'fallback'},
    {content:null,tool_calls:[
      {id:'call_a',function:{name:'weather',arguments:'{"city":"Rome"}'}},
      {id:'call_b',function:{name:'lookup',arguments:'{invalid'}},
    ]},
    {content:'',tool_calls:[{id:'call_c',name:'legacy',arguments:{query:'a'}}]},
    {content:null},
  ];
  const cases=[];
  for (const [i,message] of samples.entries()) {
    const chat={id:i===1?'resp_fixed':'chatcmpl-fixed',created:123,
      choices:[{message,finish_reason:['stop','length','content_filter','tool_calls','function_call','tool_calls'][i]}],
      usage:i===5?undefined:{prompt_tokens:2,completion_tokens:3,total_tokens:i===1?10:undefined}};
    for (const protocol of ['anthropic','responses','completions'] as const) {
      const expected=fromChat(chat,protocol,model);
      expect(expected.model).toBe(model);
      expect(expected.id).toBeTruthy();
      cases.push({path:'/v1/'+(protocol==='anthropic'?'messages':protocol),model,chat,expected});
    }
  }
  expect(cases.length).toBe(18);
  if(process.env.PG_PARITY_DIR) await Bun.write(process.env.PG_PARITY_DIR+'/protocol.json',JSON.stringify(cases));
});
