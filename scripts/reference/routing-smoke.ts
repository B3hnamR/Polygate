import {signals} from '../../backend/routing/capabilities';
import { advance } from '../../backend/routing/retry';
import { lookupNative } from '../../backend/routing/lookup';
import { absent, reconciliation } from '../../backend/routing/reconcile';
import { strict as assert } from 'node:assert';
import { selectNative } from '../../backend/routing/native';

export async function verifyRouting() {
  const base = {priority:1, latency:50, reasoning:false, tools:true, images:true,
    context:1024, score:60, penalty:0, routed:true};
  const rows = [
    {...base, score:72, tools:false},
    {...base, latency:20, routed:false},
    {...base, latency:25},
    {...base, latency:10, reasoning:true},
  ];
  const input = {chain:false, fallback:false,
    needs:{tools:true, images:false, tokens:128}};
  const automatic = await selectNative({...input, steps:['auto']}, rows);
  assert.deepEqual(automatic.picks, [3]);
  assert.deepEqual(automatic.reports[0].selected, [3]);
  assert.deepEqual(automatic.reports[0].skipped, [0]);
  const chain = await selectNative({...input, chain:true, steps:[2,'auto:fast','auto:smart']}, rows);
  assert.deepEqual(chain.picks, [2,3]);
  assert.equal(advance(chain.retry, 403), true);
  assert.equal(advance(chain.retry, 400), false);
  assert.equal(advance(automatic.retry, 503), false);
  const match = {canonical:false, upstream:true, display:false, alias:false,
    cooling:false, priority:1, score:60, latency:50};
  assert.equal(await lookupNative([match, {...match, canonical:true, cooling:true}]), 1);
  assert.equal(await lookupNative([{...match, upstream:false}]), null);
  const provider = {kind:'openai' as const, selected:[]};
  const previous = [
    {id:'back', state:'unavailable' as const, error:absent, checkedAt:0},
    {id:'recent', state:'available' as const, error:'', checkedAt:Date.now()},
    {id:'old', state:'available' as const, error:'', checkedAt:0},
  ];
  const result = await reconciliation(provider, true, previous, new Set(['back']),[
    signals('private-code-70b',{maxOutput:8192,tool_call:false,modalities:{input:['image/png']}}),
  ]);
  assert.deepEqual(result.capabilities,[{output:8192,context:0,reasoning:false,tools:false,images:true,priority:100,score:75}]);
  assert.deepEqual(result.actions, ['retry','keep','missing']);
}
