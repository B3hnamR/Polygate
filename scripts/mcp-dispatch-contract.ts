import {strict as assert} from 'node:assert';
import {resolveTool} from '../backend/mcp/dispatch';
import {indexTools} from '../backend/mcp/names';
import type {ProviderBridge} from '../backend/providers/native-transform';

export function verifyMcpDispatch(bridge:ProviderBridge){
  const servers=['one','two'].map(name=>({name,id:name+'-id',secret:'private'}));
  const tools=()=>['a.b','a_b','two🌊','two__','x'.repeat(100),'read'].map(name=>({name}));
  const names=[...indexTools(servers,tools).byName.keys(),'polygate__status','one__other','other__read','read'];
  let count=0;
  for(const scope of ['','one','two','polygate','missing']){
    for(const name of names){
      const reference=resolveTool(name,scope,servers,tools);
      const actual=resolveTool(name,scope,servers,tools,bridge);
      assert.deepEqual(actual,reference);
      if(actual&&'server' in actual)assert.ok(servers.includes(actual.server));
      count++;
    }
  }
  return count;
}
