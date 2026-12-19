import {test,expect} from 'bun:test';
import {chatMessages,annotateMessages} from '../backend/providers/zai/messages';
import {verifyZaiMessages,verifyZaiAnnotations} from '../scripts/zai-messages-contract';

test('Z.ai message conversion adapters preserve tool calls, images and validation errors',()=>{
  let calls=0;
  expect(verifyZaiMessages((input,out)=>{
    calls++;
    const {chat,kind}=JSON.parse(input.toString());
    expect(kind).toBe('zai-blocks');
    let payload;
    try{payload={messages:chatMessages(chat)};}
    catch(e){payload={invalid:(e as Error).message};}
    return out.write(JSON.stringify({payload}));
  })).toBe(26);
  expect(calls).toBe(26);
});

test('Z.ai rejects malformed bridge payloads',()=>{
  expect(()=>chatMessages({messages:[]},(_,out)=>out.write('{"payload":{"messages":[]}}'))).toThrow('Invalid native');
});

test('image labels and final-user caching round-trip through the desktop adapter',()=>{
  expect(verifyZaiAnnotations((input,out)=>{
    const {chat,kind}=JSON.parse(input.toString());
    expect(kind).toBe('zai-annotate');
    annotateMessages(chat.messages,chat.cache);
    return out.write(JSON.stringify({payload:chat}));
  })).toBe(14);
});
