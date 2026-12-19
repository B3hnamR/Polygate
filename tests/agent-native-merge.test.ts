import {expect,test} from 'bun:test';
import {nativeUndo} from '../backend/agent-native-merge';
import {mergeUndo} from '../backend/agent-merge';
import {verifyUndo} from '../scripts/agent-undo-contract';

test('binary undo ABI preserves present empty files and conflict categories',()=>{
  let calls=0;
  const count=verifyUndo((present,a,b,c,out)=>{
    calls++;
    const before=present&1?a:null,after=present&2?b:null,current=present&4?c:null;
    try{
      const result=mergeUndo(before,after,current);
      if(result===before)return -1;
      if(result===current)return -2;
      if(!result)throw Error('missing');
      return result.copy(out);
    }catch(error){
      const message=(error as Error).message;
      if(message.includes('created or deleted'))return -3;
      if(message.includes('binary'))return -4;
      if(message.includes('needed'))return -5;
      if(message.includes('overlap'))return -6;
      throw error;
    }
  });
  expect(calls).toBe(15);
  expect(count).toBe(15);
});

test('unexpected native undo status cannot write a partial file',()=>{
  const text=Buffer.from('a');
  for(const result of [-7,1000,0.5,NaN])expect(()=>nativeUndo(()=>result,text,Buffer.from('b'),Buffer.from('c'))).toThrow('Invalid native');
});
