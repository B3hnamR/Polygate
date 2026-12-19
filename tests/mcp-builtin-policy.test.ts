import {test,expect} from 'bun:test';
import {projectBuiltin} from '../backend/mcp/builtin-policy';
import {verifyMcpBuiltins} from '../scripts/mcp-builtin-contract';

test('model projections preserve ties and reject disabled providers and duplicate rows',()=>{
  const query:Parameters<typeof projectBuiltin>[0]={kind:'models',state:null,provider:null,limit:0,
    enabled:['a'],rows:[['b','available',1,99],['a','available',2,9],['a','available',1,1],['a','available',1,1]]};
  expect(projectBuiltin(query)).toEqual([2,3,1]);
  for(const bad of ['[0]','[2,2]','[4]','[-1]'])expect(()=>projectBuiltin(query,(_,out)=>out.write(bad))).toThrow();
});

test('native route selection cannot substitute a different test destination',()=>{
  const query:Parameters<typeof projectBuiltin>[0]={kind:'route',selected:'Test',rows:[['one','Other'],['two','test']]};
  expect(projectBuiltin(query)).toBe(1);
  expect(()=>projectBuiltin(query,(_,out)=>out.write('0'))).toThrow();
});
test('built-in fixture spans counts, model ordering, route lookup and log range clamping',()=>{
  expect(verifyMcpBuiltins((input,out)=>out.write(JSON.stringify(projectBuiltin(JSON.parse(input.toString()).query))))).toBe(72);
});
