import {expect,test} from 'bun:test';
import {verifyRefusals,verifyErrorEvidence} from '../scripts/refusal-contract';
import {inspectRefusal,compatibleError} from '../backend/providers/openai/refusal';
import {withOutputLimit} from '../backend/providers/openai/limits';
import type {Model} from '../backend/types';

const body={max_tokens:16000,messages:[]};
const fresh=()=>({id:'refusal-fixture',output:0} as Model);

test('standalone classification matches compatible refusal contract',()=>verifyRefusals());

test('classifier receives only the error description and excludes unrelated fields',()=>{
  const text=JSON.stringify({error:{message:'too large',param:'max_tokens'},request:{messages:['private']},
    usage:{input_tokens:4}});
  const result=inspectRefusal(text,bytes=>{
    expect(bytes.toString()).not.toContain('private');
    return 1024;
  });
  expect(result).toEqual({ceiling:1024,usage:{input_tokens:4}});
  for(const invalid of [-4,0.5,NaN,Infinity,10000000]){
    expect(inspectRefusal(text,()=>invalid).ceiling).toBe(-1);
  }
});

test('unsupported fields preserve the original refusal and never trigger a second request',async()=>{
  const text=JSON.stringify({error:{message:'Unsupported parameter: max_tokens'},usage:{input_tokens:7}});
  const response=new Response(text,{status:400,statusText:'Invalid option',headers:{
    'retry-after':'30','x-request-id':'fixture','content-type':'application/problem+json',
  }});
  let calls=0;
  const settled:unknown[]=[];
  const result=await withOutputLimit(fresh(),body,async()=>{calls++;return response;},
    {before(){},failed(usage){settled.push(usage);}});
  expect(calls).toBe(1);
  expect(result).toBe(response);
  expect(result.statusText).toBe('Invalid option');
  expect(result.headers.get('retry-after')).toBe('30');
  expect(result.headers.get('x-request-id')).toBe('fixture');
  expect(await result.text()).toBe(text);
  expect(settled).toEqual([{input_tokens:7}]);
});

test('a second refusal stays readable and cannot teach a failed ceiling',async()=>{
  const model=fresh(),sent:number[]=[];
  const response=await withOutputLimit(model,body,async payload=>{
    sent.push(payload.max_tokens);
    return new Response('max_tokens maximum is 4096',{status:400});
  });
  expect(sent).toEqual([16000,4096]);
  expect(model.output).toBe(0);
  expect(await response.text()).toBe('max_tokens maximum is 4096');
});

test('cancellation after refusal settlement stops the second generation',async()=>{
  const controller=new AbortController();
  const events:unknown[]=[];
  await expect(withOutputLimit(fresh(),body,async payload=>{
    events.push(payload.max_tokens);
    return Response.json({error:{message:'max_tokens too large',usage:{prompt_tokens:2}}},{status:400});
  },{before(){},failed(usage){events.push(usage);controller.abort(Error('cancelled'));}},
  controller.signal)).rejects.toThrow('cancelled');
  expect(events).toEqual([16000,{prompt_tokens:2}]);
});

test('native error adapter accepts only bounded decisions and retains costs on invalid replies',()=>{
  const text=JSON.stringify({error:'max_tokens too high',usage:{n:3}});
  const denied={ceiling:-1,usage:{n:3}};
  for(const n of [0,-1,NaN,999999])expect(compatibleError(text,()=>n)).toEqual(denied);
  for(const raw of ['null','{','{"ceiling":0.5}','{"ceiling":10000000}'])
    expect(compatibleError(text,(_,out)=>out.write(raw))).toEqual(denied);
  expect(compatibleError(text,()=>{throw Error('offline');})).toEqual(denied);
  expect(verifyErrorEvidence((input,out)=>out.write(JSON.stringify(inspectRefusal(input.toString()))))).toBeGreaterThan(20);
});
