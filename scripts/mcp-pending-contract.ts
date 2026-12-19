import {strict as assert} from 'node:assert';
import {pendingQueue} from '../backend/mcp/pending';
import type {ProviderBridge} from '../backend/providers/native-transform';

export function verifyMcpPending(bridge:ProviderBridge){
  const native=[pendingQueue(bridge),pendingQueue(bridge)];
  const reference=[pendingQueue(),pendingQueue()];
  try{
    for(let i=0;i<64;i++){
      const index=i%2;
      const a=native[index],b=reference[index];
      const deadline=100+(i*17)%11;
      assert.equal(a.begin(deadline),b.begin(deadline));
      assert.deepEqual(a.next(),b.next());
      if(i%3===0){
        const id=Math.floor(i/3)+1;
        assert.equal(a.settle(id),b.settle(id));
        assert.equal(a.settle(id),false);
      }
    }
    for(const i of [1,0]){
      const a=native[i],b=reference[i];
      while(b.next()){
        const next=b.next()!;
        assert.deepEqual(a.next(),next);
        assert.equal(a.settle(next[1]),b.settle(next[1]));
      }
      assert.equal(a.next(),null);
      a.close();
      assert.throws(()=>a.begin(123));
    }
  }finally{for(const queue of native)queue.close();}
}
