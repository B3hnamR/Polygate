import {test,expect} from 'bun:test';
import {pruneNative} from '../backend/agent-native-retention';

test('cleanup yields across batches and forwards the complete reference set once',async()=>{
  const requests:any[]=[];
  const root=process.cwd(),id='a'.repeat(64);
  const prune=(bytes:Buffer)=>{
    requests.push(JSON.parse(bytes.toString()));
    return requests.length===1?456:3;
  };
  expect(await pruneNative(prune,root,new Set([id]),10,true,()=>false)).toBe(203);
  expect(requests).toEqual([{action:'begin',root,refs:[id],now:10,keep:true},{action:'step'}]);
});

test('a concurrent capture cancels remaining cleanup and malformed counts fail closed',async()=>{
  const actions:string[]=[];
  const run=(reply:number,stop:boolean)=>pruneNative(input=>{
    actions.push(JSON.parse(input.toString()).action);
    return reply;
  },process.cwd(),new Set(),0,false,()=>stop&&actions.length>0);
  expect(await run(257,true)).toBe(1);
  expect(actions).toEqual(['begin','cancel']);
  for(const n of [-1,201,457,1.5]){
    actions.length=0;
    await expect(run(n,false)).rejects.toThrow('cleanup');
    expect(actions).toEqual(['begin','cancel']);
  }
});
