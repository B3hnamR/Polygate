import {strict as assert} from 'node:assert';
import {updateEconomy} from '../backend/providers/freebuff/economy';
import type {ProviderBridge} from '../backend/providers/native-transform';
import type {FreebuffAccount} from '../backend/types';

export function verifyEconomy(bridge:ProviderBridge){
  let count=0;
  for(const previous of [{},{freebucks:{wallet:{balance:10,monthlyBonus:3},prices:{fixture:1}},dailyResetAt:'previous'}]){
    const reference:Partial<FreebuffAccount>=structuredClone(previous);
    const actual:Partial<FreebuffAccount>=structuredClone(previous);
    for(const src of [
      {},{subscription:{currentTier:{id:'paid',displayName:'Fixture'}}},
      {subscription:{active:false,tier:{id:'paid'},status:'active',usage:{dayUsed:1}}},
      {subscription:{status:'active',tierId:'plan',displayName:'Test'}},
      {freebucks:{balance:0}},{freebucks:{daily:{limit:'20',spent:3,streakBonus:2,note:'hello'}}},
      {freebucks:{daily:{limit:5,spent:7,resetAt:'tomorrow',openHours:[]}}},
      {freebucks:{daily:{remaining:0,limit:10,spent:0}}},
      {freebucks:{monthlyAllowance:{limitUsd:'30',spentUsd:'1.5',remainingUsd:28.5,resetAt:'later'}}},
      {freebucks:{wallet:{balance:3,monthlyUsage:{spent:2},nextBonusAt:'soon',monthlyBonus:1}}},
      {freebucks:{balance:1,refunds:[{amount:2}],prices:{other:0}}},
      {freebucks:{},subscription:{tier:{id:'fallback'},tierId:'primary',active:0}},
    ]){
      updateEconomy(reference,src);
      updateEconomy(actual,src,bridge);
      assert.deepEqual(actual,reference);
      count++;
    }
  }
  return count;
}
