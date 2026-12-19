import {test,expect} from 'bun:test';
import {verifyMcpRoutes} from '../scripts/mcp-route-contract';
import {mcpRoute} from '../backend/mcp/route';

test('MCP default route excludes relays and reserved exits, and explicit pins stay pinned',()=>{
  const routes=[
    {id:'direct',kind:'direct',enabled:false},
    {id:'temp',kind:'proxy',enabled:true,ephemeral:true},
    {id:'special',kind:'proxy',enabled:true,only:'zai'},
    {id:'disabled',kind:'proxy',enabled:false},
    {id:'usable',kind:'warp',enabled:true},
  ] as const;
  expect(mcpRoute(routes,'temp')).toBe('usable');
  expect(mcpRoute(routes,'special','disabled')).toBe('disabled');
  expect(mcpRoute(routes.slice(0,4),'temp')).toBe('direct');
  expect(()=>mcpRoute(routes,'special','',(_,out)=>out.write('"temp"'))).toThrow('Invalid native');
});

test('native MCP route adapter never includes URLs',()=>{
  expect(verifyMcpRoutes((input,out)=>{
    expect(input.toString()).not.toContain('excluded');
    const {routes,selected,pin}=JSON.parse(input.toString());
    const rows=routes.map((r:any)=>({...r,kind:r.relay?'relay':'proxy',ephemeral:r.private}));
    return out.write(JSON.stringify(mcpRoute(rows,selected,pin)));
  })).toBe(280);
});
