import {test,expect} from 'bun:test';
import {WebStreamEncoder} from '../backend/providers/freebuff/web-stream';
import {verifyFreebuffStreams} from '../scripts/freebuff-stream-contract';

test('Freebuff stream reference includes repeated, anonymous and error frames',()=>{
  expect(verifyFreebuffStreams()).toBe(14);
});

test('native Freebuff adapter tracks thread and slot state across event blocks',()=>{
  let calls=0;
  const encoder=new WebStreamEncoder((input,out)=>{
    const {op,ids}=JSON.parse(input.toString());
    expect(op).toBe('frame');
    expect(ids).toEqual(calls===0?[]:['a']);
    calls++;
    return out.write(JSON.stringify({ids:['a'],thread:calls===1?'one':null,
      error:calls===2?'stopped':null,done:calls===2,output:'fixture'}));
  });
  expect(encoder.encodeBlock('first').done).toBe(false);
  expect(encoder.encodeBlock('second').done).toBe(true);
  expect(encoder.hasToolCalls).toBe(true);
  expect(encoder.lastThreadId).toBe('one');
  expect(encoder.upstreamError).toBe('stopped');
});

test('native Freebuff adapter rejects conflicting tool slots',()=>{
  const encoder=new WebStreamEncoder((_,out)=>out.write(JSON.stringify({
    ids:['a','a'],thread:null,error:null,done:false,output:'',
  })));
  expect(()=>encoder.encodeBlock('fixture')).toThrow('Invalid native');
});
