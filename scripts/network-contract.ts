import {strict as assert} from 'node:assert';
import {networkIndex,type RoutePicker} from '../backend/routing/network';

// Exercise each route as available, unavailable, excluded or both.
export function verifyNetwork(pick:RoutePicker){
  for(let mask=0;mask<64;mask++){
    const rows=[0,1,2].map(i=>({
      available:!!(mask&(1<<(2*i))),excluded:!!(mask&(2<<(2*i))),
      preferred:i===1,direct:i===0,warp:i===2,latency:[0,20,undefined][i],
    }));
    for(const mode of ['ordered','rotate','fastest','preferred','standby'] as const){
      for(const cursor of [0,1,4294967297]){
        const expected=networkIndex(rows,mode,cursor);
        assert.equal(networkIndex(rows,mode,cursor,pick),expected,mode+' mask '+mask+' cursor '+cursor);
      }
    }
  }
}
