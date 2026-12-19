import {strict as assert} from 'node:assert';
import {compactChatBody} from '../backend/providers/deepai/shape';
import type {ProviderBridge} from '../backend/providers/native-transform';

export function verifyCompaction(bridge:ProviderBridge){
  let count=0;
  const text=(content:string,role='user')=>({role,content});
  const tools=[
    {role:'assistant',content:null,tool_calls:[{id:'one'},{call_id:'two'},{id:'missing'}]},
    text('annotation','developer'),
    {role:'tool',tool_call_id:'one',content:'ok'},
    {role:'tool',tool_call_id:'one',content:'duplicate'},
    {role:'tool',tool_call_id:'two',content:'result'},
  ];
  for(const sample of ['x','🌊','旅行','\n"\\','سلام']){
    const long=text(sample.repeat(4200));
    for(const messages of [
      [long,text('recent')],
      [text('header','system'),text('start'),long,...tools,text('end')],
      [text('header','developer'),text('start'),...tools,long],
      [text('start'),long,tools[2],text('end')],
      [text('start'),text('x'.repeat(6500),'system')],
    ]){
      for(const limit of [1500,2048,4096]){
        const body={model:'demo',messages,stream:true,temperature:0.25};
        const expected=compactChatBody(body,limit);
        const actual=compactChatBody(body,limit,bridge);
        assert.deepEqual(actual,expected);
        assert.equal(actual.bytes,Buffer.byteLength(JSON.stringify(actual.payload)));
        count++;
      }
    }
  }
  return count;
}
