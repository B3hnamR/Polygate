import {AttemptUsage} from '../../backend/dispatch/usage';
import { strict as assert } from 'node:assert';
import { checkNativeRate, reserveNative } from '../../backend/native-tokens';
import type { ApiKey } from '../../backend/types';

// Only the isolated smoke worker calls this. Never add keys to the user's settings.
export async function verifyTokenLedger() {
  const key: ApiKey = {
    id: 'smoke-tokens', name: 'Synthetic', value: '', enabled: true, limit: 0,
    used: 10, budget: 110, tpm: 100,
  };
  const charges: number[] = [];
  const record = (id: string, tokens: number) => {
    assert.equal(id, key.id);
    key.used = (key.used || 0) + tokens;
    charges.push(tokens);
  };
  const target = {model: 'one/a', upstream: 'a'};
  const bound=(ceiling:number)=>({kind:'openai' as const,ceiling,input:0,n:1,best:1,fixed:false});
  const reserve = (amount: number) => reserveNative(key, amount, record, target,undefined,bound(amount));
  key.models = ['two/a'];
  await assert.rejects(reserve(70), {status: 403, type: 'permission_error'});
  key.models = ['one/a'];
  const first = reserve(70);
  await assert.rejects(reserve(31), {status: 429, type: 'insufficient_quota'});
  const hold = await first;
  const usage=new AttemptUsage();
  usage.begin(hold,30,'private-model','private-route');
  usage.delta({content:'private-output'});
  usage.observe({prompt_tokens:12,completion_tokens:8},true);
  usage.complete=true;
  usage.settle();
  hold.settle(50);
  assert.deepEqual(charges, [20]);
  await assert.rejects(reserve(81), {status: 429, type: 'insufficient_quota'});
  key.budget = 500;
  await assert.rejects(reserve(81), {status: 429, type: 'rate_limit_error'});
  const last = await reserve(80);
  await assert.rejects(checkNativeRate(key), {status: 429, type: 'rate_limit_error'});
  last.settle(Number.NaN);
  assert.deepEqual(charges, [20, 80]);
  const other={...key,id:'smoke-other'};
  await checkNativeRate(other);
  const controller=new AbortController();
  const pending=reserveNative(other,100,record,target,controller.signal,bound(100));
  controller.abort(new Error('cancel during hold'));
  await assert.rejects(pending,/cancel during hold/);
  await assert.rejects(reserveNative(other,100,record,target,controller.signal,bound(100)),/cancel during hold/);
  await checkNativeRate(other);
  assert.deepEqual(charges,[20,80]);
}
