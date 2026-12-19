import {strict as assert} from 'node:assert';
import {quotaReport,balanceReport} from '../backend/providers/qwenwork/quota';
import type {ProviderBridge} from '../backend/providers/native-transform';

export function verifyQwenQuota(bridge:ProviderBridge){
  let count=0;
  for(const plan of [undefined,{name:' Pro ',type:'trial',auto_renew:false,tier:2,private:'skip',pid:{id:5}}]){
    for(const previous of [null,0,3.5,50]){
      for(const quota of [{},{remaining:0,available:4},{available:'3.5',total:10},{remaining:-1},{exceeded:true},
        {remaining:7,exceeded:true},{remaining:'bad',available:3,exceeded:true},{remaining:null,available:0,total:'7'}]){
        assert.deepEqual(quotaReport({plan,quota},previous,bridge),quotaReport({plan,quota},previous));
        count++;
      }
    }
  }
  for(const data of [{},{balance:0,uid:2},{credits:'1',available:2},{balance:1,total:20,remaining:5,used:15}]){
    assert.deepEqual(balanceReport(data,bridge),balanceReport(data));
    count++;
  }
  return count;
}
