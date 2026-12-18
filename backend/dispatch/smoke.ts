import {strict as assert} from 'node:assert';
import {failureDecision, type Failure} from './failure';

export async function verifyDispatch(){
  const initial:Failure={kind:'http',status:503,remaining:true,refused:false,pool:false,chain:false,later:false};
  const {signal}=new AbortController();
  const cases:Partial<Failure>[]=[
    {},{remaining:false},{status:403},{status:403,chain:true,later:true},
    {kind:'route',status:0,later:true},{kind:'transport',status:0,remaining:false},
  ];
  const pending=cases.map(patch=>failureDecision({...initial,...patch},signal));
  assert.deepEqual(await Promise.all(pending),['retry','finish','reject','finish','next','finish']);
  const cancel=new AbortController();
  const late=failureDecision(initial,cancel.signal);
  cancel.abort(new Error('synthetic cancellation'));
  await assert.rejects(late,/synthetic cancellation/);
  assert.equal(await failureDecision({...initial,status:400},signal),'finish');
}
