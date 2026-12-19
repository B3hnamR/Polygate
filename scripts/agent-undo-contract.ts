import {strict as assert} from 'node:assert';
import {nativeUndo,type UndoBridge} from '../backend/agent-native-merge';
import {mergeUndo} from '../backend/agent-merge';

type FileBytes=Buffer|null;
function attempt(run:()=>FileBytes){
  try{return {bytes:run()};}
  catch(error){return {error:(error as Error).message};}
}

export function verifyUndo(bridge:UndoBridge){
  const first=Buffer.from('one\r\ntwo\r\nthree\r\nfour\r\nfive\r\n');
  const second=Buffer.from('ONE\r\ntwo\r\nthree\r\nfour\r\nfive\r\n');
  const third=Buffer.from('ONE\r\ntwo\r\nthree\r\nfour\r\nFIVE\r\n');
  const empty=Buffer.alloc(0);
  const bytes=Buffer.from([0,255,1]);
  const cases:[FileBytes,FileBytes,FileBytes][]=[
    [null,null,null],[bytes,null,null],[null,bytes,bytes],[bytes,empty,empty],
    [first,first,bytes],[null,null,empty],[empty,null,bytes],[null,empty,bytes],
    [first,second,third],[first,second,Buffer.from(second)],[empty,second,second],
    [bytes,first,third],[Buffer.from([255]),second,third],
    [Buffer.alloc(2*1024*1024+1,65),second,third],
    [Buffer.from('one\n'),Buffer.from('two\n'),Buffer.from('three\n')],
  ];
  for(const [a,b,c] of cases){
    assert.deepEqual(attempt(()=>nativeUndo(bridge,a,b,c)),attempt(()=>mergeUndo(a,b,c)));
  }
  return cases.length;
}
