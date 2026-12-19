import {strict as assert} from 'node:assert';
import {buddyBalance} from '../backend/providers/workbuddy/balance';
import type {ProviderBridge} from '../backend/providers/native-transform';

export function verifyBuddyBalance(bridge:ProviderBridge){
  let count=0;
  for(const previous of [null,0,4,50]){
    for(const cn of [false,true]){
      for(const row of [
        {},{CycleCapacitySize:10,CycleCapacityRemain:0,CycleTotalCapacity:10,CycleRemainCapacity:0},
        {CapacitySize:7,CapacityRemain:2,CycleTotalCapacity:'7',CycleRemainCapacity:'2'},
        {CycleCapacitySize:0,CapacitySize:'5',CapacityRemain:'1.25',CycleTotalCapacity:5,CycleRemainCapacity:1.25},
        {CycleCapacitySize:2,CycleCapacityRemain:1,CapacitySize:9,CapacityRemain:5,CycleTotalCapacity:2,CycleRemainCapacity:1},
        {CycleCapacitySize:2,CycleCapacityRemain:'bad',CycleTotalCapacity:2,CycleRemainCapacity:'bad'},
      ]){
        const list=[row,row];
        assert.deepEqual(buddyBalance(cn,previous,list,bridge),buddyBalance(cn,previous,list));
        count++;
      }
    }
  }
  return count;
}
