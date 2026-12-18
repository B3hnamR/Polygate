import { validRetry, type Retry } from './retry';
import type { Model } from '../types';
import type { Needs } from '../plan';
import { GatewayError } from '../queue';
import { forget, listen, sendFrame } from '../native-pipe';

export type Step = number | 'auto' | 'auto:smart' | 'auto:fast';
type Report = {selected: number[]; skipped: number[]; extra: number; relaxed: boolean};
type Plan = {retry: Retry; picks: number[]; reports: Report[]};
type Input = {
  steps: Step[];
  agent: boolean;
  chain: boolean;
  fallback: boolean;
  needs: Needs;
};
let sequence = 0;
const unavailable = () => new GatewayError('Model selection unavailable', 503, 'models_unavailable');
const finite = (n: number) => Number.isFinite(n) ? n : 0;

// Snapshot positions keep the private pipe independent of user-defined model names.
export function candidate(m: Model, penalty: number, routed: boolean) {
  return {
    priority: finite(m.priority), score: finite(m.score), penalty,
    latency: finite(m.latency) || 1e9, reasoning: Boolean(m.reasoning),
    tools: typeof m.tools === 'boolean' ? m.tools : null,
    images: typeof m.images === 'boolean' ? m.images : null,
    context: Number.isSafeInteger(m.context) && m.context > 0 ? m.context : 0, routed,
  };
}

export function selectNative(input: Input, rows: ReturnType<typeof candidate>[]) {
  const id = ++sequence;
  const valid = (i: number) => Number.isSafeInteger(i) && i >= 0 && i < rows.length;
  return new Promise<Plan>((resolve, reject) => {
    listen('R' + id, decision => {
      forget('R' + id);
      try {
        const plan = JSON.parse(decision) as Plan;
        if (!validRetry(plan.retry, input.chain, plan.picks.length) || !plan.picks.every(valid) || plan.reports.length !== input.steps.filter(s => typeof s === "string").length
          || !plan.reports.every(r => typeof r.relaxed === "boolean" && r.selected.every(i => valid(i) && plan.picks.includes(i)) &&
          r.skipped.every(valid) && Number.isSafeInteger(r.extra) && r.extra >= 0
        )) throw unavailable();
        resolve(plan);
      } catch {
        reject(unavailable());
      }
    });
    sendFrame('PGR', {id, ...input, rows});
  });
}
