import {expect,test} from 'bun:test';
import {verifyDeepaiReplies} from '../scripts/deepai-reply-contract';
import {responsesToChatSse} from '../backend/providers/deepai/reply';

test('DeepAI reply references are independent of byte fragmentation',async()=>{
  expect(await verifyDeepaiReplies()).toBe(33);
});

test('native DeepAI converter releases a single terminal marker and drops stale length',async()=>{
  const body='data: {"type":"response.completed"}\n\ndata: [DONE]\n\n';
  const upstream=new Response(body,{headers:{'content-type':'text/event-stream','content-length':String(body.length)}});
  let calls=0;
  const result=await responsesToChatSse(upstream,'fixture',(input,out)=>{
    calls++;
    const {head}=JSON.parse(input.toString());
    return out.write(JSON.stringify({state:{done:true},done:true,chunks:[{...head,choices:[]}]}));
  });
  const resultText=await result.text();
  expect(result.headers.has('content-length')).toBe(false);
  expect(resultText.split('[DONE]').length).toBe(2);
  expect(calls).toBe(1);
});

test('invalid converter output does not silently replace a reply',async()=>{
  await expect(responsesToChatSse(Response.json({output_text:'demo'}),'fixture',()=>0)).rejects.toThrow('Invalid native');
});
