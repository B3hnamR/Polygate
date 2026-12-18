import {test,expect} from 'bun:test';
import {AttemptUsage} from '../backend/dispatch/usage';

test('settle detaches each reservation before callbacks and keeps retries independent',()=>{
  const usage=new AttemptUsage();
  const charges:number[]=[];
  const hold={amount:50,settle(n:number){charges.push(n);usage.settle();}};
  usage.begin(hold,10,'m','r');
  usage.delta({reasoning:'1234',tool_calls:[{function:{arguments:'abcd'}}]});
  usage.observe({prompt_tokens:2,completion_tokens:1},true);
  usage.settle();
  usage.settle();
  usage.begin(hold,20,'second','other');
  usage.observe({prompt_tokens:2,completion_tokens:0},true);
  usage.complete=true;
  usage.settle();
  expect(charges).toEqual([12,2]);
  expect(usage.spent).toEqual([{model:'m',route:'r',input:10,output:2},{model:'second',route:'other',input:2,output:0}]);
});

test('refusal counters are independent and malformed totals preserve estimates',()=>{
  const u=new AttemptUsage();
  const charges:number[]=[];
  const hold={amount:12,settle:(n:number)=>charges.push(n)};
  u.begin(hold,10,'m','r');
  u.refuse('{"usage":{"input_tokens":0,"completion_tokens":-1,"output_tokens":4}}');
  u.begin(hold,10,'m','r');
  u.observe({prompt_tokens:1e100,completion_tokens:2.1},false);
  expect(u.exceeded).toBe(true);
  u.refuse('invalid');
  expect(charges).toEqual([4,13]);
});

test('a later unfinished choice invalidates a provisional terminal usage report',()=>{
  const u=new AttemptUsage();
  let total=0;
  u.begin({amount:100,settle:n=>{total=n;}},10,'m','r');
  u.observe({prompt_tokens:2,completion_tokens:1},true);
  u.observe(undefined,false);
  u.complete=true;
  u.settle();
  expect(total).toBe(11);
});
