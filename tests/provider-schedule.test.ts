import {test,expect} from 'bun:test';
import {schedule,type QwenPlan} from '../backend/providers/schedule';
import {verifySchedule} from '../scripts/schedule-contract';

test('rotation, manual preference, paused accounts and credit weighting',()=>{
  expect(verifySchedule((input,out)=>out.write(JSON.stringify(schedule(JSON.parse(input.toString())))))).toBe(890);
  const plan:QwenPlan={kind:'qwenwork',ready:[true,false,true],selected:0,manual:null,rotate:true};
  expect(schedule(plan)).toEqual([2,0]);
  expect(schedule({...plan,manual:0})).toEqual([0,2]);
  for(const order of [[0],[1,2],[0,0],[0,3],[-1,0]]){
    expect(()=>schedule(plan,(_,out)=>out.write(JSON.stringify(order)))).toThrow('Invalid native');
  }
});
