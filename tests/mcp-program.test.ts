import {test,expect} from 'bun:test';
import {programConfig,publicEnvironment} from '../backend/mcp/program';

test('local MCP packet preserves literal arguments and environment in one bounded line',()=>{
  const args=['value with spaces','工具','%PATH%','a"b','line\nbreak'];
  const env={DEMO:'a\nb'};
  const packet=programConfig(process.execPath,{command:'npx',args,env,cwd:'work dir'});
  expect(packet.toString().split('\n')).toHaveLength(2);
  expect(JSON.parse(packet.toString())).toEqual({command:'npx',args,env,cwd:'work dir'});
  expect(()=>programConfig('relative',{command:'npx'})).toThrow('Invalid');
  expect(()=>programConfig(process.execPath,{command:' '})).toThrow('Invalid');
  expect(()=>programConfig(process.execPath,{command:'npx',args:Array(101).fill('a')})).toThrow('Invalid');
  expect(()=>programConfig(process.execPath,{command:'npx',env:{LONG:'x'.repeat(1024*1024)}})).toThrow('1 MiB');
});

test('the local program parent never inherits PolyGate environment variables',()=>{
  process.env.PolyGate_Test_Mcp='private';
  try{
    expect(Object.keys(publicEnvironment()).some(k=>/^polygate_/i.test(k))).toBe(false);
  }finally{delete process.env.PolyGate_Test_Mcp;}
});
