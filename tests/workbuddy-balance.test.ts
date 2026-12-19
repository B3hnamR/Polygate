import {expect,test} from 'bun:test';
import {buddyBalance} from '../backend/providers/workbuddy/balance';
import {verifyBuddyBalance} from '../scripts/workbuddy-balance-contract';

test('WorkBuddy projects only numeric fields and handles credit changes',()=>{
  const item={CycleRemainCapacity:'2.25',CycleTotalCapacity:10,token:'private',AccountId:'secret'};
  expect(buddyBalance(false,5,[item],(input,out)=>{
    expect(JSON.parse(input.toString())).toEqual({cn:false,previous:5,rows:[[10,2.25,null,null]]});
    return out.write(JSON.stringify({credits:2.25,total:10,delta:-2.75}));
  })).toEqual({credits:2.25,total:10,delta:-2.75});
  expect(buddyBalance(true,2,[{CapacitySize:10,CapacityRemain:2}])).toEqual({credits:2,total:10,delta:null});
  expect(buddyBalance(false,5,[])).toEqual({error:'missing'});
  expect(buddyBalance(false,5,[{}])).toEqual({error:'incomplete'});
  expect(()=>buddyBalance(false,5,[item],(_,out)=>out.write('{"credits":1,"total":10,"delta":5}'))).toThrow();
});

test('balance contract covers both regions and checks the bridge',()=>{
  expect(verifyBuddyBalance((input,out)=>{
    const {cn,previous,rows}=JSON.parse(input.toString());
    let credits=0,total=0;
    for(const [cycle,left,base,available] of rows){
      const offset=cn&&!(cycle>0);
      const n=offset?available:left,t=offset?base:cycle;
      if(n===null||t===null)return out.write('{"error":"invalid"}');
      credits+=n;total+=t;
    }
    const delta=previous!==null&&credits!==previous?credits-previous:null;
    return out.write(JSON.stringify({credits,total,delta}));
  })).toBe(48);
});
