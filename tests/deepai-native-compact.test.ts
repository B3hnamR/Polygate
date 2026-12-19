import {test,expect} from 'bun:test';
import {verifyCompaction} from '../scripts/deepai-compact-contract';
import {compactChatBody} from '../backend/providers/deepai/shape';

test('desktop chat budget uses actual UTF-8 bytes and preserves paired tools',()=>{
  let calls=0;
  expect(verifyCompaction((input,out)=>{
    calls++;
    const {kind,chat}=JSON.parse(input.toString());
    expect(kind).toBe('deepai-compact');
    const body={model:'demo',messages:chat.messages,stream:true,temperature:0.25};
    expect(chat.overhead).toBe(Buffer.byteLength(JSON.stringify({...body,messages:[]})));
    expect(chat.costs).toEqual(chat.messages.map((m:unknown)=>1+Buffer.byteLength(JSON.stringify(m))));
    const {payload,changed,truncated,dropped}=compactChatBody(body,chat.limit);
    return out.write(JSON.stringify({payload:{messages:payload.messages,changed,truncated,dropped}}));
  })).toBe(75);
  expect(calls).toBe(75);
});

test('rejects invalid counts and rechecks the final wire size',()=>{
  const body={messages:[{content:'a'.repeat(5000)},{content:'recent'}]};
  const reply=(dropped:number)=>(_:Buffer,out:Buffer)=>out.write(JSON.stringify({
    payload:{changed:true,dropped,truncated:0,messages:body.messages},
  }));
  expect(()=>compactChatBody(body,2048,reply(-1))).toThrow('Invalid native');
  expect(compactChatBody(body,2048,reply(0)).changed).toBe(false);
});
