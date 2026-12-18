import {test,expect} from 'bun:test';
import {orderedHealth} from '../backend/dispatch/native-health';
import {nextHealth, type Health} from '../backend/dispatch/health';
import type {Model} from '../backend/types';

const model=()=>({id:'local',state:'available',checkedAt:1,failCount:0,cooldownUntil:0} as Model);
const event={status:429,quota:false,cooldowns:true,firstPause:900000,retryAfter:0,now:200};
const current=()=>true;

test('two concurrent failures escalate in observation order without blocking another model',async()=>{
  const a=model(), b=model();
  const gate=Promise.withResolvers<Health>();
  const first=orderedHealth(a,event,current,h=>Object.assign(a,h),()=>gate.promise);
  const second=orderedHealth(a,event,current,h=>Object.assign(a,h),async h=>nextHealth(h,event));
  await orderedHealth(b,event,current,h=>Object.assign(b,h),async h=>nextHealth(h,event));
  expect(a.failCount).toBe(0);
  expect(b.failCount).toBe(1);
  gate.resolve(nextHealth(a,event));
  await Promise.all([first,second]);
  expect(a.failCount).toBe(2);
  expect(a.cooldownUntil).toBe(3600200);
});

test('replacement during a decision invalidates in-flight and queued writes',async()=>{
  const m=model();
  let active=m, writes=0, calls=0;
  const submit=()=>orderedHealth(m,event,()=>active===m,()=>writes++,async h=>{
    calls++;
    return nextHealth(h,event);
  });
  const first=submit(),second=submit();
  active=model();
  await Promise.all([first,second]);
  expect(writes).toBe(0);
  expect(calls).toBe(1);
});

test('a later manual state change wins over delayed health data',async()=>{
  const m=model();
  const task=orderedHealth(m,event,current,h=>Object.assign(m,h),async h=>nextHealth(h,event));
  m.state='unchecked';
  await task;
  expect(m.state).toBe('unchecked');
  expect(m.failCount).toBe(0);
});

test('a missing parent falls back once and a failed save does not poison the queue',async()=>{
  const m=model();
  const offline=async()=>{throw Error('closed');};
  const first=orderedHealth(m,event,current,()=>{throw Error('save');},offline);
  const second=orderedHealth(m,{...event,retryAfter:999999.5},current,h=>Object.assign(m,h),offline);
  await expect(first).rejects.toThrow('save');
  await second;
  expect(m.failCount).toBe(1);
  expect(m.cooldownUntil).toBe(1000199.5);
});
