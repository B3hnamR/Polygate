import {expect,test} from 'bun:test';
import {verifyFreebuffSession} from '../scripts/freebuff-session-contract';
import {absorbSession,projectSession,type ManagedSession} from '../backend/providers/freebuff/session-state';

test('Freebuff session updates exclude identifiers and raw errors',()=>{
  expect(verifyFreebuffSession((input,out)=>{
    const {row,model,now,ceiling}=JSON.parse(input.toString());
    for(const key of ['instanceId','instance_id','error','message'])expect(row).not.toHaveProperty(key);
    return out.write(JSON.stringify(projectSession(row,model,now,ceiling)));
  })).toBe(12);
});

test('queue metadata is discarded when a session activates and expires',()=>{
  const entry:ManagedSession={status:'none',heartbeatCount:1};
  absorbSession(entry,{status:'queued',position:1,estimated_wait_ms:10,instance_id:'id'},'model',100,5000);
  expect(entry.pollAfterMs).toBe(1100);
  expect(entry.queueDepth).toBe(1);
  absorbSession(entry,{status:'active',expiresAt:'2030-01-01T00:00:00Z'},'model',1100,5000);
  expect(entry.instanceId).toBe('id');
  expect(entry.pollAfterMs).toBeUndefined();
  expect(entry.position).toBeUndefined();
  expect(entry.queueDepth).toBeUndefined();
  expect(entry.expiresAtMs).toBe(Date.UTC(2030,0,1));
  absorbSession(entry,{status:'ended'},'model',2100,5000);
  expect(entry.instanceId).toBeUndefined();
  expect(entry.expiresAtMs).toBeUndefined();
});

test('invalid queue delays never mutate the local session',()=>{
  const entry={status:'none',heartbeatCount:0};
  expect(()=>absorbSession(entry,{},'demo',0,5000,(_,out)=>out.write(JSON.stringify({
    status:'queued',model:'demo',pollAfterMs:1,clearInstance:false,
  })))).toThrow('Invalid native');
  expect(entry).toEqual({status:'none',heartbeatCount:0});
});
