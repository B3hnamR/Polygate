import {strict as assert} from 'node:assert';
import {lifecycle,type Snapshot} from '../backend/mcp/lifecycle';
import type {ProviderBridge} from '../backend/providers/native-transform';

export function verifyMcpLifecycle(bridge:ProviderBridge){
  let count=0;
  for(const intent of ['sync','acquire','reconnect'] as const)
    for(const state of ['off','connecting','ready','error'] as const)
      for(let bits=0;bits<32;bits++){
        const s:Snapshot={intent,state,enabled:!!(bits&1),same:!!(bits&2),opening:!!(bits&4),
          connected:!!(bits&8),cooling:!!(bits&16)};
        assert.equal(lifecycle(s,bridge),lifecycle(s));
        count++;
      }
  return count;
}
