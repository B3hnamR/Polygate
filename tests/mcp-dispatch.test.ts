import {test,expect} from 'bun:test';
import {resolveTool} from '../backend/mcp/dispatch';
import {verifyMcpDispatch} from '../scripts/mcp-dispatch-contract';

test('dispatch returns original instances without forwarding credentials',()=>{
  expect(verifyMcpDispatch((input,out)=>{
    expect(input.toString()).not.toContain('private');
    const {name,scope,servers}=JSON.parse(input.toString()).target;
    const rows=servers.map(([id,name,tools]:[string,string,string[]])=>({id,name,tools}));
    const target=resolveTool(name,scope,rows,(s:any)=>s.tools.map((name:string)=>({name})));
    const result=target&&'server' in target?{index:rows.indexOf(target.server),tool:target.tool}:target;
    return out.write(JSON.stringify(result));
  })).toBe(80);
});

test('rejects native dispatch into an unrelated server or an unlisted substituted tool',()=>{
  const servers=[{id:'one',name:'one'},{id:'two',name:'two'}];
  for(const reply of [{index:1,tool:'read'},{index:0,tool:'other'},{index:2,tool:'read'},{builtin:'read'}]){
    expect(()=>resolveTool('one__read','',servers,()=>[],(_,out)=>out.write(JSON.stringify(reply)))).toThrow('Invalid native');
  }
});
