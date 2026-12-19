import {test,expect} from 'bun:test';
import {inspectionRequest,inspectionReply,inspectNativeGit} from '../backend/agent-native-git';
import path from 'node:path';

test('private Git requests retain literal paths and reject escapes before launch',async()=>{
  const folder=path.resolve('example');
  for(const file of ['','..','outer/../../file',path.resolve('elsewhere'),'abc\0def'])
    expect(()=>inspectionRequest(folder,file)).toThrow('inside');
  expect(JSON.parse(inspectionRequest(folder,'a b.txt'))).toEqual({folder,file:'a b.txt',confirmed:true});
  await expect(inspectNativeGit('relative',folder)).rejects.toThrow('Git inspection failed');
});

test('Git replies must match the requested path and size limits',()=>{
  const result={repository:true,file:'a',worktree:'diff',staged:'',truncated:false};
  expect(inspectionReply(JSON.stringify(result),'a')).toEqual(result);
  expect(()=>inspectionReply(JSON.stringify(result),'b')).toThrow();
  expect(()=>inspectionReply(JSON.stringify({...result,worktree:'a'.repeat(200001)}),'a')).toThrow();
  expect(()=>inspectionReply('not json')).toThrow();
  expect(inspectionReply('{"repository":false}')).toEqual({repository:false});
  expect(()=>inspectionReply('{"error":"Git unavailable"}')).toThrow('Git unavailable');
});
