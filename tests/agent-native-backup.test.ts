import {test,expect} from 'bun:test';
import {snapshotReply,captureNative,restoreNative} from '../backend/agent-native-backup';
import {beforeFile} from '../backend/agent-backup';

const saved={hash:'f'.repeat(64),mode:0o644};
const reply=(files:unknown,excluded:unknown=[],limited?:unknown)=>snapshotReply(JSON.stringify({files,excluded,limited}),2);

test('native snapshots preserve exact saved paths inside a limited scan',()=>{
  const backup=reply({'src/file':saved,['__proto__']:saved},[''],true);
  expect(beforeFile(backup,'src/file')).toEqual(saved);
  expect(beforeFile(backup,'__proto__')).toEqual(saved);
  expect(beforeFile(backup,'missed')).toBeUndefined();
  const full=reply({},['venv']);
  expect(beforeFile(full,'venv/file')).toBeUndefined();
  expect(beforeFile(full,'new')).toBeNull();
});

test('rejects invalid snapshots before recording undo data',async()=>{
  for(const key of ['../test','/test','./x','a//b','a\\b','a\0b','x/..']){
    expect(()=>reply({[key]:saved})).toThrow();
    expect(()=>reply({},[key])).toThrow();
  }
  for(const files of [null,[],{a:saved,b:saved,c:saved},{a:null},{a:{...saved,hash:'invalid'}},{a:{...saved,mode:512}}])
    expect(()=>reply(files)).toThrow();
  expect(()=>reply({},[],1)).toThrow();
  expect(()=>snapshotReply('?',2)).toThrow();
  await expect(captureNative('relative',process.cwd(),process.cwd(),'f'.repeat(64),2,2)).rejects.toThrow('backup failed');
});

test('native restores require a known prior state and distinguish deletion from an empty file',()=>{
  const folder=process.cwd();
  const calls:any[]=[];
  const apply=(input:Buffer)=>{calls.push(JSON.parse(input.toString()));return 0;};
  const empty=Buffer.alloc(0);
  expect(()=>restoreNative(apply,folder,'a',saved,undefined,empty)).toThrow();
  expect(()=>restoreNative(apply,folder,'../b',saved,null,empty)).toThrow();
  expect(()=>restoreNative(apply,folder,'a',null,saved.hash,Buffer.from('x'))).toThrow();
  expect(calls.length).toBe(0);
  restoreNative(apply,folder,'a',saved,null,empty);
  restoreNative(apply,folder,'a',null,saved.hash,empty);
  expect(calls).toEqual([{folder,file:'a',expected:'',...saved},{folder,file:'a',expected:saved.hash,hash:'',mode:0}]);
  expect(()=>restoreNative(()=>-1,folder,'a',saved,null,empty)).toThrow('Could not restore');
});
