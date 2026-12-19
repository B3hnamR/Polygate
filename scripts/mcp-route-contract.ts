import {strict as assert} from 'node:assert';
import {mcpRoute} from '../backend/mcp/route';
import type {ProviderBridge} from '../backend/providers/native-transform';

export function verifyMcpRoutes(bridge:ProviderBridge){
  let count=0;
  for(let mask=0;mask<8;mask++){
    const routes=[
      {id:'direct',enabled:!!(mask&1),kind:'direct'},
      {id:'relay',enabled:true,kind:'relay'},
      {id:'private',enabled:true,kind:'proxy',ephemeral:true},
      {id:'only',enabled:true,kind:'proxy',only:'deepai'},
      {id:'p',enabled:!!(mask&2),kind:'proxy',url:'excluded'},
      {id:'w',enabled:!!(mask&4),kind:'warp'},
    ] as const;
    for(const selected of ['direct','relay','private','only','p','w','removed']){
      for(const pin of ['','direct','p','w','removed']){
        const actual=mcpRoute(routes,selected,pin,bridge);
        assert.equal(actual,mcpRoute(routes,selected,pin));
        count++;
      }
    }
  }
  return count;
}
