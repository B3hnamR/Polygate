import {strict as assert} from 'node:assert';
import {WebStreamEncoder} from '../backend/providers/freebuff/web-stream';
import type {ProviderBridge} from '../backend/providers/native-transform';

export function verifyFreebuffStreams(bridge?:ProviderBridge){
  const block=(...events:unknown[])=>events.map(e=>'data: '+JSON.stringify(e)).join('\r\n')+'\r\n\r\n';
  const tool=(toolCallId?:string)=>({type:'agent_tool',toolName:'fixture',toolCallId});
  const text={type:'delta',text:'🌊'};
  const done=block({type:'done'});
  const series=[
    [block({type:'meta',threadId:'one'}),block(text,{type:'reasoning_delta',text:'abc'},{type:'agent_delta',text:'二'}),done],
    [block(tool('abc'),tool()),block({type:'title',thread_id:'two'},tool('abc')),block(tool(),tool('__proto__')),done],
    [block(text),block({error:{message:'unavailable'}})],
    [block(tool('abc'),{error:'interrupted'})],
    ['event: keepalive\ndata: malformed\ndata: [DONE]\n\n',block(text),done],
    [block({type:'meta',threadId:null,thread_id:'one'},text,{type:'done'})],
  ];
  let count=0;
  for(const blocks of series){
    const reference=new WebStreamEncoder();
    const actual=new WebStreamEncoder(bridge);
    for(const input of blocks){
      const expected=reference.encodeBlock(input);
      const result=actual.encodeBlock(input);
      assert.deepEqual(result,expected);
      assert.equal(actual.lastThreadId,reference.lastThreadId);
      assert.equal(actual.upstreamError,reference.upstreamError);
      assert.equal(actual.hasToolCalls,reference.hasToolCalls);
      if(actual.upstreamError)assert.ok(!result.output.includes('[DONE]'));
      count++;
    }
  }
  return count;
}
