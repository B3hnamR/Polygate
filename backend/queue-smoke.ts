import { queue } from './gateway';
import { NativeQueue } from './native-queue';
import { strict as assert } from 'node:assert';

// Runs before the disposable desktop smoke worker accepts traffic.
export async function verifyAdmission() {
  assert(queue instanceof NativeQueue);
  const { max, capacity } = queue;
  const signal = new AbortController().signal;
  queue.max = 1;
  queue.capacity = 1;
  const release = await queue.acquire('a', 1, signal);
  const abort = new AbortController();
  const waiting = queue.acquire('b', 1, abort.signal);
  await assert.rejects(queue.acquire('c', 1, signal), {type:'queue_full', status:429});
  abort.abort();
  await assert.rejects(waiting, {status:408});
  await assert.rejects(queue.acquire('b', 1, signal, 30), {type:'queue_timeout', status:429});
  const next = queue.acquire('b', 1, signal);
  release();
  release();
  const finish = await next;
  assert.equal(queue.active, 1);
  finish();
  assert.equal(queue.active, 0);
  assert.equal(queue.waiting.length, 0);
  const first = await queue.acquire('a', 1, signal);
  const sameKey = queue.acquire('a', 1, signal);
  queue.max = 0;
  queue.drain();
  const parallel = await queue.acquire('b', 1, signal);
  assert.equal(queue.active, 2);
  assert.equal(queue.waiting.length, 1);
  first();
  (await sameKey)();
  parallel();
  queue.max = max;
  queue.capacity = capacity;
  queue.drain();
}
