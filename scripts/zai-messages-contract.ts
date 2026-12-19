import {strict as assert} from 'node:assert';
import {chatMessages,annotateMessages} from '../backend/providers/zai/messages';
import type {ProviderBridge} from '../backend/providers/native-transform';

export function verifyZaiMessages(bridge:ProviderBridge){
  const user=(content:unknown)=>({role:'user',content});
  const call=(args:unknown)=>({role:'assistant',tool_calls:[{id:'one',function:{name:'weather',arguments:args}}]});
  const reply={role:'tool',tool_call_id:'one',content:'sunny'};
  const image={type:'image_url',image_url:'data:image/png;base64,abc'};
  const cases=[
    [],[user('')],[user('Hello 🌊'),user('next')],[user({})],[user([image])],
    [user([{type:'image_url',image_url:{url:'https://example.invalid/a'}}])],
    [user([{type:'image_url',image_url:'data:image/png,abc'}])],[user([{type:'image_url'}])],
    [user([{type:'input_text',text:'one'},{type:'text',text:2}])],
    [user([{type:'other'}])],[user([{}])],[{role:'other'}],
    [{role:'system',content:[image]}],[{role:'system',content:'only system'}],
    [user('a'),{role:'developer',content:'policy'},user('b')],
    ...['{}','bad','',null,{city:'Oslo'},'["a"]'].map(value=>[call(value),reply,user('end')]),
    ...['thinking','redacted_thinking','image','tool_use','tool_result'].map(type=>[user([{type,data:'sample'}])]),
  ];
  function check(messages:unknown[],adapter?:ProviderBridge){
    try{return chatMessages({messages},adapter);}
    catch(e){return (e as Error).message;}
  }
  for(const rows of cases)assert.deepEqual(check(rows,bridge),check(rows));
  return cases.length;
}

export function verifyZaiAnnotations(bridge:ProviderBridge){
  let count=0;
  const image={type:'image',source:{type:'url',url:'https://example.invalid/a'}};
  const data={type:'image',source:{type:'base64',media_type:'image/webp',data:'AA=='}};
  const marker={type:'text',text:'[Image: source: existing]'};
  for(const content of ['hello','',[],[image],[image,marker],[image,data],[{type:'text',text:'cached',cache_control:{type:'ephemeral',ttl:'1h'}}]]){
    for(const enabled of [true,false]){
      const original=[{role:'user',content:'first'},{role:'user',content},{role:'assistant',content:[image]}];
      const expected=structuredClone(original);
      const actual=structuredClone(original);
      annotateMessages(expected,enabled);
      annotateMessages(actual,enabled,bridge);
      assert.deepEqual(actual,expected);
      count++;
    }
  }
  return count;
}
