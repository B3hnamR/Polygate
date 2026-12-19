import {expect,test} from 'bun:test';
import {verifyOrder} from '../scripts/order-contract';
import {orderModels} from '../backend/routing/model-order';

test('model ordering keeps cooldown, priority, adjusted score, latency and stable ties',()=>{
  verifyOrder();
  verifyOrder((bytes,out)=>{
    const pos=Array.from({length:bytes.length/32},(_,i)=>i);
    const field=(i:number,k:number)=>bytes.readDoubleLE(32*i+k*8);
    pos.sort((a,b)=>field(a,0)-field(b,0)||field(a,1)-field(b,1)||field(b,2)-field(a,2)||field(a,3)-field(b,3));
    pos.forEach((n,i)=>out.writeUInt32LE(n,i*4));
    return pos.length;
  });
});

test('missing, duplicate and out of range positions cannot publish a reordered catalog',()=>{
  const rows=['one','two'].map(id=>({id,priority:1,score:1,latency:0,cooldownUntil:0}));
  for(const [count,last] of [[1,1],[2,0],[2,3]]){
    expect(()=>orderModels(rows,new Map(),0,(input,out)=>{
      expect(input.length).toBe(64);
      out.writeUInt32LE(0,0);
      out.writeUInt32LE(last,4);
      return count;
    })).toThrow(/model order/);
  }
  expect(rows.map(r=>r.id)).toEqual(['one','two']);
});
