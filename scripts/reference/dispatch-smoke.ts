import {nativeHealth} from '../../backend/dispatch/native-health';
import {strict as assert} from 'node:assert';
import {failureDecision, type Failure} from '../../backend/dispatch/failure';

export async function verifyDispatch(){
  const fresh={state:'available' as const,failCount:0,cooldownUntil:0,model:'private-model'};
  const event={status:429,quota:false,cooldowns:true,firstPause:900000,
    retryAfter:999999.5,now:100,message:'private-error'};
  const deadline=AbortSignal.timeout(3000);
  const resting=await nativeHealth(fresh,event,deadline);
  assert.deepEqual(resting,{state:'cooldown',failCount:1,cooldownUntil:1000099.5});
  const failed=await nativeHealth(resting,{...event,status:403,quota:true},deadline);
  assert.deepEqual(failed,{state:'cooldown',failCount:2,cooldownUntil:3600100});
  assert.deepEqual(await nativeHealth(failed,{...event,status:200},deadline),
    {state:'available',failCount:0,cooldownUntil:0});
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
