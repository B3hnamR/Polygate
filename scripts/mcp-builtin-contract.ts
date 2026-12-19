import {strict as assert} from 'node:assert';
import {projectBuiltin} from '../backend/mcp/builtin-policy';
import type {ProviderBridge} from '../backend/providers/native-transform';

export function verifyMcpBuiltins(bridge:ProviderBridge){
  let count=0;
  function compare(query:Parameters<typeof projectBuiltin>[0]){
    assert.deepEqual(projectBuiltin(query,bridge),projectBuiltin(query));
    count++;
  }
  for(const now of [1,100,101])compare({kind:'status',now,models:[['available',0],['unchecked',100],['unavailable',101]],
    routes:[[true,100],[false,101],[true,0]],servers:['ready','off','error']});
  for(const selected of ['proxy','TEST','unknown','direct'])compare({kind:'route',rows:[['direct','Direct'],['proxy','Test']],selected});
  for(const limit of [-1,0,1.9,3,2000]){
    for(const minutes of [0,1.5,120,20000])compare({kind:'logs',now:1_900_000_000_000,minutes,limit});
    for(const state of [null,'available','unchecked'])for(const provider of [null,'a','disabled'])
      compare({kind:'models',enabled:['a','b'],state,provider,limit,
        rows:[['a','available',2,5],['a','unchecked',1,3],['a','available',1,2],['b','available',1,2],['disabled','available',1,99]]});
  }
  return count;
}
