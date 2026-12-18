import { preserveTestState } from '../tests/setup';
import { test, expect, afterAll } from 'bun:test';
import { models, settings } from '../backend/state';
import { chosenModels } from '../backend/routing/select';
import { routingSnapshot } from '../backend/routing/snapshot';
import type { Model } from '../backend/types';

const restore = preserveTestState();
afterAll(() => restore());

test('export automatic and chain results from an isolated reference catalog', async () => {
  models.clear();
  settings.providers = [{id:'demo', name:'Demo', kind:'openai', enabled:true,
    baseUrl:'http://127.0.0.1', models:[], apiKey:'', routeId:'direct'}];
  settings.routes = [{id:'direct', kind:'direct', name:'Direct', enabled:true, url:'', models:[]}];
  const chain = {id:'chain', name:'custom', enabled:true, models:['demo/5','auto:fast','demo/2','auto:smart']};
  settings.chains = [chain];
  const catalog: Model[] = [];
  for (let i=0; i<20; i++) {
    const m: Model = {
      id:'demo/'+i, name:'Demo '+i, providerId:'demo', upstreamId:String(i), context:2048,
      output:0, state:i===6?'unavailable':'available', cooldownUntil:i===8?Date.now()+60000:0,
      tools:i>=13, images:i%3===0, latency:100-i, priority:1, reasoning:i===19,
      score:i===3?70:60, failCount:0, error:'', checkedAt:0,
    };
    models.set(m.id,m);
    catalog.push(m);
  }
  const cases = [];
  for (const requested of ['auto','auto:fast','auto:smart','custom']) {
    for (const fallback of [false,true]) {
      settings.fallback = fallback;
      for (const tokens of [20,3000]) {
        const needs = {tools:true, images:false, tokens};
        const key = {id:'fixture', name:'Fixture', enabled:true, value:'', limit:0, agent:!fallback,
          models:catalog.filter(m=>m.id!=='demo/17').map(m=>m.id)};
        const {input,rows,eligible} = routingSnapshot(requested,key,needs,requested==='custom'?chain:undefined);
        const {picks:picked} = await chosenModels(requested,key,needs,[]);
        const expected = picked.map(m=>eligible.indexOf(m));
        expect(expected.every(i=>i>=0)).toBe(true);
        expect(picked.length).toBeGreaterThan(0);
        cases.push({request:{...input,rows,id:cases.length},expected});
      }
    }
  }
  if (process.env.PG_PARITY_DIR) await Bun.write(process.env.PG_PARITY_DIR+'/routing.json',JSON.stringify(cases));
});
