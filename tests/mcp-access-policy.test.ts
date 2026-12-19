import {test,expect} from 'bun:test';
import {accessDecision,visibleTools,type Grants} from '../backend/mcp/access-policy';
import {verifyMcpAccess} from '../scripts/mcp-access-contract';

test('live MCP authorization keeps expiry and budget edge semantics',()=>{
  const identity={dashboard:false,admitted:true,presented:true,unchanged:true,enabled:true,
    expires:100,now:100,used:1,budget:2,hub:true};
  expect(accessDecision(identity)).toBe('allow');
  expect(accessDecision({...identity,used:2})).toBe('inactive');
  expect(accessDecision({...identity,now:101})).toBe('inactive');
  expect(accessDecision({...identity,unchanged:false})).toBe('changed');
  expect(accessDecision({...identity,admitted:false,dashboard:true})).toBe('required');
  expect(accessDecision({...identity,presented:false,admitted:false,dashboard:true})).toBe('allow');
  expect(accessDecision({...identity,hub:false})).toBe('off');
});

test('server grants, per-tool opt-in and disabled entries all apply together',()=>{
  const g:Grants={caller:'k',enabled:true,keys:['k'],disabled:['write'],
    shared:[['read','v1'],['write','v1']],tools:[['read','v2'],['read','v1'],['write','v1']]};
  expect(visibleTools(g)).toEqual([1]);
  expect(visibleTools({...g,shared:[]})).toEqual([]);
  expect(visibleTools({...g,shared:null})).toEqual([0,1]);
  expect(visibleTools({...g,caller:'wrong'})).toEqual([]);
  for(const bad of ['[1,1]','[-1]','[3]','[2,0]','null'])
    expect(()=>visibleTools(g,(_,out)=>out.write(bad))).toThrow('Invalid native');
});

test('MCP access comparison covers admission and consent snapshots',()=>{
  expect(verifyMcpAccess((input,out)=>{
    const req=JSON.parse(input.toString());
    return out.write(JSON.stringify(req.op==='access'?accessDecision(req.identity):visibleTools(req.grants)));
  })).toBe(840);
});
