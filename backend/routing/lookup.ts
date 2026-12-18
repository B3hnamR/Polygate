import {decision} from '../dispatch/decision';
import { GatewayError } from '../queue';

export type Match = {
  canonical: boolean; upstream: boolean; display: boolean; alias: boolean;
  cooling: boolean; priority: number; score: number; latency: number;
};
let sequence = 0;

export async function lookupNative(rows:Match[],signal?:AbortSignal) {
  const reply=await decision('PGX',{id:++sequence,rows},signal);
  signal?.throwIfAborted();
  if(reply==='null')return null;
  const index=Number(reply);
  if(Number.isSafeInteger(index)&&String(index)===reply&&index>=0&&index<rows.length)return index;
  throw new GatewayError('Model lookup unavailable',503,'models_unavailable');
}
