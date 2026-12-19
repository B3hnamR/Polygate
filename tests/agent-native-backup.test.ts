import {test,expect} from 'bun:test';
import {snapshotReply,captureNative} from '../backend/agent-native-backup';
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
