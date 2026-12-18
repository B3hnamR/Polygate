import type {ReservationBound} from './dispatch/allowance';
import type { Evidence } from './dispatch/usage';
import type { ApiKey } from './types';
import { forget, listen, sendFrame } from './native-pipe';
import { GatewayError } from './queue';

let sequence = 0;
const valid = (value: number) => Number.isSafeInteger(value) && value >= 0;
const invalid = () => new GatewayError('Cannot establish a safe token allowance for this request', 400, 'invalid_request_error');

type Target = {model: string; upstream?: string};
function request(key: ApiKey, amount?: number, target?: Target, signal?:AbortSignal,bound?:ReservationBound) {
  signal?.throwIfAborted();
  const id = ++sequence;
  const {id: keyId, used = 0, budget = 0, tpm = 0} = key;
  if (![used, budget, tpm, amount ?? 0].every(valid)) throw invalid();
  if (amount!==undefined && (budget||tpm) && (!bound ||
    ![bound.input,bound.ceiling,bound.n,bound.best,bound.max??0,bound.completion??0,bound.output??0].every(valid))) throw invalid();
  return new Promise<number>((resolve, reject) => {
    const cancel=()=>{
      forget('T'+id);
      // The control pipe is FIFO. A zero settlement follows the reserve even
      // when the approval is still in flight. Unknown tickets are a no-op.
      if(amount!==undefined) sendFrame('PGT',{op:'settle',id,now:Date.now(),tokens:0});
      reject(signal?.reason);
    };
    signal?.addEventListener('abort',cancel,{once:true});
    listen('T' + id, decision => {
      signal?.removeEventListener('abort',cancel);
      forget('T' + id);
      if (decision === 'ok') return resolve(id);
      const [reason, delay] = decision.split(':');
      const needs = 'This request needs a ' + amount?.toLocaleString() + ' token allowance, exceeding this key\'s ';
      if (reason === 'forbidden') return reject(new GatewayError(
        'This API key is not allowed to use that model', 403, 'permission_error'));
      if (reason === 'budget') return reject(new GatewayError(
        needs + 'remaining token budget. Lower max_completion_tokens/max_tokens or increase the key budget.',
        429, 'insufficient_quota'));
      if (reason === 'rate' || reason === 'allowance') {
        const message = reason === 'rate' ? `Token rate limit of ${tpm}/min reached for this key`
          : needs + tpm.toLocaleString() + '/min token rate limit. Lower max_completion_tokens/max_tokens or wait for capacity.';
        return reject(new GatewayError(message, 429, 'rate_limit_error', Number(delay) || 1));
      }
      reject(new GatewayError('Token accounting unavailable', 503, 'gateway_error'));
    });
    const permission = target && {
      ...target, grants: key.models ?? [], kinds: key.modelGrantKinds ?? {},
    };
    sendFrame('PGT', {permission, bound, op: amount === undefined ? 'check' : 'reserve', id, key:keyId,
      now:Date.now(), amount, used, budget, tpm});
  });
}

export async function checkNativeRate(key: ApiKey,signal?:AbortSignal) {
  if (key.tpm) await request(key,undefined,undefined,signal);
}

export async function reserveNative(key: ApiKey, amount: number, record: (id:string, tokens:number) => void, target: Target,signal?:AbortSignal,bound?:ReservationBound) {
  const keyId = key.id;
  const id = await request(key, amount, target,signal,bound);
  let settled = false;
  return {amount, settle(tokens: number, evidence?:Evidence) {
    if (settled) return;
    settled = true;
    const debit = valid(tokens) ? tokens : amount;
    // The next reserve frame follows this settlement and includes the updated used counter.
    sendFrame('PGT', {op:'settle', id, now:Date.now(), ...(evidence ? {evidence} : {tokens:debit})});
    record(keyId, debit);
  }};
}
