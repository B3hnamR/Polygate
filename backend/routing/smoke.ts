import { strict as assert } from 'node:assert';
import { selectNative } from './native';

export async function verifyRouting() {
  const base = {priority:1, latency:50, reasoning:false, tools:true, images:true,
    context:1024, score:60, penalty:0, routed:true};
  const rows = [
    {...base, score:72, tools:false},
    {...base, latency:20, routed:false},
    {...base, latency:25},
    {...base, latency:10, reasoning:true},
  ];
  const input = {agent:false, chain:false, fallback:false,
    needs:{tools:true, images:false, tokens:128}};
  const automatic = await selectNative({...input, steps:['auto']}, rows);
  assert.deepEqual(automatic.picks, [3]);
  assert.deepEqual(automatic.reports[0].skipped, [0]);
  const chain = await selectNative({...input, chain:true, steps:[2,'auto:fast','auto:smart']}, rows);
  assert.deepEqual(chain.picks, [2,3]);
}
