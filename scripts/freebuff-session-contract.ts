import {strict as assert} from 'node:assert';
import {absorbSession,type ManagedSession} from '../backend/providers/freebuff/session-state';
import type {ProviderBridge} from '../backend/providers/native-transform';

export function verifyFreebuffSession(bridge:ProviderBridge){
  let count=0;
  const actual:ManagedSession={status:'none',heartbeatCount:2};
  const reference={...actual};
  for(const session of [
    {},{status:' queued ',instance_id:'private-id',position:3,queue_depth:10,estimated_wait_ms:20},
    {status:'QUEUED',queueDepth:0,estimatedWaitMs:'3500'},
    {status:'queued',position:1,estimatedWaitMs:20000},
    {status:'ACTIVE',expiresAt:'2030-01-02T03:04:05.000Z',model:'other'},
    {status:'active',instanceId:'other-id',expires_at:'invalid'},
    {status:'superseded',message:'session replaced'},
    {status:'active',instanceId:'third-id'},{status:'ended'},
    {status:'rate_limited',error:'wait'},{status:'disabled'},{status:'future_status'},
  ]){
    const now=100000+count*1000;
    absorbSession(reference,session,'model',now,5000);
    absorbSession(actual,session,'model',now,5000,bridge);
    assert.deepEqual(actual,reference);
    count++;
  }
  return count;
}
