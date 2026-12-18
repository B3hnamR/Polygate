// Run separately so the pipe replacement cannot affect other worker tests.
import {expect, mock, test} from 'bun:test';
import {signals} from '../backend/routing/capabilities';

const pending=new Map<string,(reply:string)=>void>();
let wire='', frame='';
mock.module('../backend/native-pipe',()=>({
  nativeEnabled:true,
  listen:(id:string,fn:(reply:string)=>void)=>pending.set(id,fn),
  forget:(id:string)=>pending.delete(id),
  sendFrame:(tag:string,data:{id:number})=>{
    frame=tag+' '+JSON.stringify(data);
    pending.get('L'+data.id)?.(wire);
  },
}));

const {reconciliation}=await import('../backend/routing/reconcile');
const row={context:0,output:1024,tools:true,reasoning:false,score:50,priority:100};
const plan={actions:['keep' as const],capabilities:[row]};
function read(reply:unknown){
  wire=typeof reply==='string'?reply:JSON.stringify(reply);
  return reconciliation({kind:'openai'},false,[
    {id:'private-old',state:'available',checkedAt:1,error:''},
  ],new Set(['private-new']),[signals('private-new',{maxOutput:1024})]);
}

test('invalid plans cannot retire models on partial discovery or poison the next refresh',async()=>{
  for(const reply of [
    '{','closed',null,[],{...plan,actions:['remove']},{...plan,actions:[]},
    {...plan,capabilities:[]},
    ...[{output:2048},{output:-1},{tools:false},{images:true},{priority:0},{score:100}]
      .map(change=>({...plan,capabilities:[{...row,...change}]})),
  ]){
    await expect(read(reply)).rejects.toThrow('Existing models were kept');
    expect(pending.size).toBe(0);
  }
  expect(await read({...plan,capabilities:[{...row,extra:'ignored'}]})).toEqual(plan);
  expect(frame.startsWith('PGL ')).toBe(true);
  expect(frame).not.toContain('private-');
  expect(pending.size).toBe(0);
});
