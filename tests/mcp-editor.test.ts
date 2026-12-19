import {test,expect} from 'bun:test';
import {verifyMcpEditor} from '../scripts/mcp-editor-contract';
import {editor} from '../backend/mcp/editor';
import {parseImport,cleanServer,slug} from '../backend/mcp/config';

test('editor compares reserved names, transport transitions, key grants and masked fields',()=>{
  expect(verifyMcpEditor((input,out)=>out.write(JSON.stringify(editor(JSON.parse(input.toString()).edit))))).toBe(119);
  expect(slug('123 Example!!!',['example','example-2'])).toBe('example-3');
  expect(slug('Polygate')).toBe('polygate-tools');
});

test('import keeps explicit disabled state and rejects malformed program arguments',()=>{
  const results=parseImport({servers:{
    a:{url:'https://example.invalid/sse?demo',disabled:true,command:'unused'},
    b:{command:'local',args:'not an array'},c:{command:['tool','one two'],enabled:false},
  }});
  expect(results[0]).toMatchObject({name:'a',transport:'sse',enabled:false});
  expect(results[1].invalid).toContain('array');
  expect(results[2]).toMatchObject({name:'c',transport:'stdio',args:['one two'],enabled:false});
});

test('a masked field cannot inherit values from the prototype',()=>{
  const saved=cleanServer({transport:'stdio',name:'local',command:'example',env:{KEY:'fixture'}},undefined,true);
  expect(()=>cleanServer({env:{constructor:'••••••••'}},saved,true)).toThrow('no saved value');
  expect(cleanServer({env:{KEY:'••••••••'}},saved,false).env).toEqual({KEY:'fixture'});
});
