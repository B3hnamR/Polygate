import {strict as assert} from 'node:assert';
import {byteDiff} from '../backend/agent-diff';
import type {ProviderBridge} from '../backend/providers/native-transform';

export function verifyDiff(bridge:ProviderBridge){
  let count=0;
  const compare=(file:string,before:string,after:string)=>{
    const a=Buffer.from(before),b=Buffer.from(after);
    assert.deepEqual(byteDiff(file,a,b,bridge),byteDiff(file,a,b));
    count++;
  };
  const corpus=['','first','first\n','first\r\n','second\nfirst\n','\n\n','🔎\nیک\n二','x\nx\ny\nx'];
  for(const a of corpus)for(const b of corpus)compare('a b/🌊.md',a,b);
  compare('context','a\nb\nc\nd\ne\nf\ng\nh\ni\nj\n','a\nb\nc\nd\nE\nf\ng\nh\ni\nj\n');
  compare('many','a\n'.repeat(1001),'b\n'.repeat(1001));
  compare('long','','🌊'.repeat(110000));
  return count;
}
