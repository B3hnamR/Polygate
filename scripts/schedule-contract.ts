import {strict as assert} from 'node:assert';
import {schedule,type QwenPlan,type BuddyPlan} from '../backend/providers/schedule';
import type {ProviderBridge} from '../backend/providers/native-transform';

export function verifySchedule(bridge:ProviderBridge){
  let count=0;
  function compare(plan:QwenPlan|BuddyPlan){
    assert.deepEqual(schedule(plan,bridge),schedule(plan),JSON.stringify(plan));
    count++;
  }
  for(let mask=0;mask<16;mask++){
    const ready=[0,1,2,3].map(i=>Boolean(mask&(1<<i)));
    for(const selected of [null,0,1,2,3])for(const manual of [null,0,1,2,3])for(const rotate of [true,false]){
      compare({kind:'qwenwork',ready,selected,manual,rotate});
    }
  }
  for(const mode of ['sequential','weighted','round_robin'] as const){
    for(const random of [0,0.12,0.25,0.58,0.999])for(const cursor of [0,1,2,3,7,100]){
      compare({kind:'workbuddy',rows:[[null,0],[100,1],[9,2]],mode,cursor,random});
    }
  }
  return count;
}
