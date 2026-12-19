import {strict as assert} from 'node:assert';
import {indexTools} from '../backend/mcp/names';
import type {ProviderBridge} from '../backend/providers/native-transform';

export function verifyMcpNames(bridge:ProviderBridge){
  const cases=[
    ['echo','a.b','a b','a_b','two🌊','two__','echo'],
    ['x'.repeat(100),'x'.repeat(101),'x'.repeat(99)+'!','x'.repeat(99)+'?'],
    Array.from({length:200},(_,i)=>'echo.'+i),
  ];
  let count=0;
  for(const tools of cases){
    const servers=['one','two'].map(id=>({id,name:id,private:'excluded'}));
    const list=()=>tools.map(name=>({name}));
    const reference=indexTools(servers,list);
    const actual=indexTools(servers,list,bridge);
    assert.deepEqual([...actual.byName],[...reference.byName]);
    for(const server of servers)for(const tool of list()){
      const name=actual.nameOf(server,tool);
      assert.deepEqual(actual.byName.get(name),{server,tool:tool.name});
      assert.ok(name.length<=64);
      count++;
    }
  }
  return count;
}
