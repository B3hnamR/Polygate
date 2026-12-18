import { forget, listen, sendFrame } from '../native-pipe';
import { GatewayError } from '../queue';

export type Match = {
  canonical: boolean; upstream: boolean; display: boolean; alias: boolean;
  cooling: boolean; priority: number; score: number; latency: number;
};
let sequence = 0;

export function lookupNative(rows: Match[]) {
  const id = ++sequence;
  return new Promise<number | null>((resolve, reject) => {
    listen('X' + id, reply => {
      forget('X' + id);
      if (reply === 'null') return resolve(null);
      const index = Number(reply);
      if (Number.isSafeInteger(index) && String(index) === reply && index >= 0 && index < rows.length) {
        return resolve(index);
      }
      reject(new GatewayError('Model lookup unavailable', 503, 'models_unavailable'));
    });
    sendFrame('PGX', {id, rows});
  });
}
