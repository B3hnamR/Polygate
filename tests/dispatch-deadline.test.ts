import {test,expect} from 'bun:test';
import {EventEmitter} from 'node:events';
import type {ServerResponse} from 'node:http';
import {dispatchDeadline} from '../backend/dispatch/deadline';

function setup(ms=20) {
  const res=new EventEmitter() as ServerResponse;
  const deadline=dispatchDeadline(res,()=>ms);
  return {res,deadline,signal:deadline.controller.signal};
}

test('backpressure suspends silence only after first byte',async()=>{
  const {deadline,signal}=setup();
  try {
    deadline.firstByte();
    deadline.backpressure(true);
    deadline.refresh();
    await Bun.sleep(45);
    expect(signal.aborted).toBe(false);
    deadline.backpressure(false);
    await Bun.sleep(45);
    expect(signal.reason).toMatchObject({status:504,message:'The upstream stopped sending data'});
  }finally{deadline.dispose();}
});

test('waiting for the first byte retains the original deadline',async()=>{
  const {deadline,signal}=setup();
  try {
    deadline.backpressure(true);
    await Bun.sleep(45);
    expect(signal.reason).toMatchObject({status:504,message:'Gateway request deadline exceeded'});
  }finally{deadline.dispose();}
});

test('disconnect is terminal and cleanup cannot rearm a timer',async()=>{
  const {res,deadline,signal}=setup();
  res.emit('close');
  deadline.dispose();
  expect(signal.reason.status).toBe(499);
  expect(res.listenerCount('close')).toBe(0);
  const completed=setup();
  completed.deadline.dispose();
  completed.deadline.firstByte();
  completed.deadline.refresh();
  completed.res.emit('close');
  await Bun.sleep(45);
  expect(completed.signal.aborted).toBe(false);
});
