import {strict as assert} from 'node:assert';
import {accessDecision,visibleTools,type Grants} from '../backend/mcp/access-policy';
import type {ProviderBridge} from '../backend/providers/native-transform';

export function verifyMcpAccess(bridge:ProviderBridge){
  let count=0;
  for(let n=0;n<64;n++){
    for(const expires of [0,99,100,101])for(const used of [0,1,2]){
      const identity={dashboard:!!(n&1),admitted:!!(n&2),presented:!!(n&4),unchanged:!!(n&8),
        enabled:!!(n&16),hub:!!(n&32),now:100,expires,used,budget:2};
      assert.equal(accessDecision(identity,bridge),accessDecision(identity));
      count++;
    }
  }
  for(const caller of [null,'a','b'])for(const enabled of [true,false]){
    for(const keys of [[],['a']])for(const disabled of [[],['other']]){
      for(const shared of [null,[],[['read','v1'],['other','v1']]] as Grants['shared'][]){
        const g:Grants={caller,keys,enabled,disabled,shared,tools:[['read','v2'],['other','v1'],['read','v1']]};
        assert.deepEqual(visibleTools(g,bridge),visibleTools(g));
        count++;
      }
    }
  }
  return count;
}
