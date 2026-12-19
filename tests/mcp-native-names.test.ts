import {expect,test} from 'bun:test';
import {indexTools} from '../backend/mcp/names';
import {verifyMcpNames} from '../scripts/mcp-names-contract';

test('MCP dashboard and dispatch share both directions of the tool index',()=>{
  expect(verifyMcpNames((input,out)=>{
    expect(input.toString()).not.toContain('excluded');
    const {rows}=JSON.parse(input.toString());
    const servers:{id:string;name:string;tool:string}[]=rows.map(([id,name,tool]:string[])=>({id,name,tool}));
    const index=indexTools(servers,s=>[{name:s.tool}]);
    return out.write(JSON.stringify(servers.map(s=>index.nameOf(s,{name:s.tool}))));
  })).toBe(422);
});

test('collisions with a previously assigned suffix never overwrite a tool',()=>{
  const server={id:'fixture',name:'s'};
  const list=(...names:string[])=>indexTools([server],()=>names.map(name=>({name})));
  const taken=list('a.b','a b').nameOf(server,{name:'a b'}).slice(3);
  const index=list(taken,'a.b','a b');
  expect(index.byName.size).toBe(3);
  expect(index.byName.get('s__'+taken)?.tool).toBe(taken);
  expect(index.nameOf(server,{name:'a b'})).not.toBe('s__'+taken);
});

test('duplicate or malformed names from the native bridge are rejected',()=>{
  for(const names of [['same','same'],['only'],['valid','bad.name']]){
    expect(()=>indexTools([{id:'s',name:'s'}],()=>[{name:'a'},{name:'b'}],
      (_,out)=>out.write(JSON.stringify(names)))).toThrow('Invalid native');
  }
});
