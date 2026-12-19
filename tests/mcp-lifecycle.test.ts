import {test,expect} from 'bun:test';
import {lifecycle,type Snapshot} from '../backend/mcp/lifecycle';
import {verifyMcpLifecycle} from '../scripts/mcp-lifecycle-contract';

const s:Snapshot={intent:'acquire',state:'error',same:true,enabled:true,opening:false,connected:false,cooling:true};

test('a replaced MCP server does not inherit the previous connection backoff',()=>{
  expect(lifecycle(s)).toBe('defer');
  expect(lifecycle({...s,same:false})).toBe('connect');
  expect(lifecycle({...s,opening:true})).toBe('join');
  expect(lifecycle({...s,opening:true,same:false})).toBe('connect');
  expect(lifecycle({...s,enabled:false,opening:true})).toBe('disable');
  expect(lifecycle({...s,intent:'reconnect'})).toBe('connect');
  expect(lifecycle({...s,state:'ready',connected:false})).toBe('connect');
  expect(lifecycle({...s,state:'ready',connected:true})).toBe('reuse');
});

test('native lifecycle snapshots exclude configuration and refuse unsafe reuse',()=>{
  expect(verifyMcpLifecycle((input,out)=>{
    const req=JSON.parse(input.toString());
    expect(Object.keys(req.snapshot).sort()).toEqual(Object.keys(s).sort());
    return out.write(JSON.stringify(lifecycle(req.snapshot)));
  })).toBe(384);
  expect(()=>lifecycle(s,(_,out)=>out.write('"reuse"'))).toThrow('Invalid native');
  expect(()=>lifecycle({...s,enabled:false},(_,out)=>out.write('"connect"'))).toThrow('Invalid native');
});
