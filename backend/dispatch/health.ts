import type { Model } from '../types';

export type Health = Pick<Model, 'state' | 'failCount' | 'cooldownUntil'>;
export type Observation = {
  status: number;
  quota: boolean;
  cooldowns: boolean;
  firstPause: number;
  retryAfter: number;
  now: number;
};

export function nextHealth(current: Health, event: Observation): Health {
  const {status, quota, cooldowns, firstPause, retryAfter, now} = event;
  const {state, failCount, cooldownUntil} = current;
  if (status < 400) return {state:'available', failCount:0, cooldownUntil:0};
  const limited = status === 429 || quota;
  const transient = status === 403 || status >= 500;
  if (!cooldowns && (limited || transient)) {
    return {state:'unchecked', failCount, cooldownUntil:0};
  }
  if (limited) {
    const delay = failCount === 0 ? firstPause : failCount < 3 ? 3600000 : 21600000;
    return {state:'cooldown', failCount:failCount+1, cooldownUntil:now+Math.max(delay, retryAfter)};
  }
  if (status === 404 || status === 410) return {state:'unavailable', failCount, cooldownUntil};
  if (transient) return {state:'cooldown', failCount:failCount+1, cooldownUntil:now+60000};
  return {state, failCount, cooldownUntil};
}
