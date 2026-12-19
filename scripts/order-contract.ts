import {strict as assert} from 'node:assert';
import {orderModels,type ModelOrder} from '../backend/routing/model-order';

export function verifyOrder(bridge?:ModelOrder){
  const base={id:'a',priority:10,score:75,cooldownUntil:0,latency:5};
  const rows=[base,{...base,id:'b',score:83},{...base,id:'c',priority:1,cooldownUntil:101},
    {...base,id:'d',latency:0},{...base,id:'e',score:79,latency:3},{...base,id:'f',priority:5}];
  const penalties=new Map([['b',8],['e',4]]);
  const rank=(now:number)=>orderModels(rows,penalties,now,bridge).map(r=>r.id).join('');
  assert.equal(rank(100),'feabdc');
  assert.equal(rank(101),'cfeabd');
  penalties.clear();
  assert.equal(rank(100),'fbeadc');
  assert.equal(rows[0],base);
  const many=Array.from({length:2049},(_,i)=>({...base,id:String(i),priority:i%13,score:i%71,latency:i%7,cooldownUntil:i%2}));
  assert.deepEqual(orderModels(many,penalties,0,bridge),orderModels(many,penalties,0));
}
