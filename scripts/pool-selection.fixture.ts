// Run alone. This replaces only the worker transport.
import {expect,mock,test} from 'bun:test';
const pending=new Map<string,(result:string)=>void>();
let result='',packet='';
mock.module('../backend/native-pipe',()=>({
  nativeEnabled:true,
  listen:(id:string,fn:(result:string)=>void)=>pending.set(id,fn),
  forget:(id:string)=>pending.delete(id),
  sendFrame:(tag:string,data:{id:number})=>{
    packet=tag+' '+JSON.stringify(data);
    pending.get('F'+data.id)?.(result);
  },
}));
const {poolSelection}=await import('../backend/providers/pool-selection');
const base={id:'private-basic',name:'private-name'};
const paid={id:'private-paid',paidVariantOf:base.id};
const rows=[base,paid];

test('native pool responses cannot silently enable paid variants or drop visible models',async()=>{
  for(result of ['closed','null','[1]','[]','[0,0]','[-1]','[2]','["0"]']){
    await expect(poolSelection('workbuddy',rows)).rejects.toThrow('Existing models were kept');
    expect(pending.size).toBe(0);
  }
  result='[0]';
  expect(await poolSelection('workbuddy',rows)).toEqual([base]);
  await expect(poolSelection('workbuddy',rows,[paid.id])).rejects.toThrow('Invalid pool');
  result='[1]';
  expect(await poolSelection('workbuddy',rows,[paid.id])).toEqual([paid]);
  expect(packet.startsWith('PGF ')).toBe(true);
  expect(packet).not.toContain('private');
  result='[0,1]';
  expect(await poolSelection('qwenwork',rows)).toEqual(rows);
  result='[1,0]';
  await expect(poolSelection('qwenwork',rows)).rejects.toThrow('Invalid pool');
});
