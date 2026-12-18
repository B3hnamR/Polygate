import { createHmac, randomBytes } from 'node:crypto';
import type { ApiKey } from './types';
import { forget, listen, sendFrame } from './native-pipe';
import { GatewayError } from './queue';

// Random on each worker launch. Neither the HMAC secret nor raw keys go over the pipe.
const secret = randomBytes(32);
const fingerprint = (value: string) => value ? createHmac('sha256', secret).update(value).digest('hex') : '';
const unavailable = () => new GatewayError('Client authorization unavailable', 503);
let sequence = 0;

function describe(k: ApiKey) {
  const limits = [k.expiresAt ?? 0, k.budget ?? 0, k.used ?? 0, k.rpm ?? 0, k.tpm ?? 0];
  const valid = limits.every(n => Number.isSafeInteger(n) && n >= 0);
  const [expires, budget, used, rpm, tpm] = valid ? limits : [0, 0, 0, 0, 0];
  return {id: k.id, tag: fingerprint(k.value), enabled: valid && k.enabled === true,
    expires, budget, used, rpm, tpm};
}

export async function nativeAccess(keys: ApiKey[], value: string, count: boolean) {
  const id = ++sequence;
  const snapshot = keys.map(describe);
  const decision = await new Promise<string>(resolve => {
    listen('A' + id, reply => {
      forget('A' + id);
      resolve(reply);
    });
    sendFrame('PGA', {id, now: Date.now(), count, presented: fingerprint(value), keys: snapshot});
  });
  if (decision === 'invalid') return undefined;
  const match = /^(\d+):(ok|disabled|expired|budget|rpm|rate)(?::(\d+))?$/.exec(decision);
  if (!match) throw unavailable();
  const entry = snapshot[Number(match[1])];
  if (!entry) throw unavailable();
  return {entry, status: match[2], wait: Number(match[3]) || 1};
}
