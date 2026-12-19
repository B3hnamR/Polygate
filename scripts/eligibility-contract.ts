import {strict as assert} from 'node:assert';
import {eligible,type Eligibility} from '../backend/routing/eligibility';
import type {Route} from '../backend/types';

export function verifyEligibility(evaluate:Eligibility){
  const base:Route={id:'fixture',kind:'proxy',enabled:true,url:'',name:'test',models:[]};
  const variants:Partial<Route>[]=[
    {},{enabled:false},{ephemeral:true},{id:'proxy-pool'},{only:'kilo'},{only:'free'},
    {kind:'direct'},{cooldownUntil:100},{cooldownUntil:101},{exhaustedUntil:101},
    {kind:'warp',exhaustedUntil:101},
  ];
  for(const scope of ['spread','standby','listed','last'] as const){
    for(const kind of [undefined,'free','kilo','openai','opencode','workbuddy','qwenwork','deepai','zai','freebuff']){
      for(const patch of variants){
        const route={...base,...patch};
        for(const flags of [0,1,2,3]){
          const settings={allowDirect:!!(flags&1),spreadDirect:!!(flags&2)};
          for(const until of [100,101]){
            const args=[route,kind,scope,settings,100,until] as const;
            assert.equal(eligible(...args,evaluate),eligible(...args),
              JSON.stringify({scope,kind,patch,flags,until}));
          }
        }
      }
    }
  }
}
