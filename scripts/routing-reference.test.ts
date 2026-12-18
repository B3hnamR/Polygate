import { exactSnapshot, resolveExact } from '../backend/routing/exact';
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

test('export anonymous exact lookup cases against the compatibility resolver', async () => {
  models.clear();
  settings.providers = ['generic','qw','off'].map(id => ({
    id, name:id, kind:id === 'qw' ? 'qwenwork' : 'openai', enabled:id !== 'off',
    baseUrl:'http://127.0.0.1', models:[], apiKey:'', routeId:'direct',
  }));
  function add(providerId:string, upstreamId:string, priority:number, name:string, cooling = false) {
    const id = providerId + '/' + upstreamId;
    models.set(id, {id, providerId, upstreamId, priority, name, state:'available', score:60,
      context:2048, output:0, tools:true, reasoning:false, failCount:0, error:'',
      latency:50, cooldownUntil:cooling ? Date.now()+60000 : 0, checkedAt:0});
  }
  add('generic','shared',2,'First');
  add('qw','shared',1,'Second');
  add('generic','paused',1,'Cooling',true);
  add('qw','paused',2,'Ready');
  add('qw','qwen3.8-flash',3,'Display');
  add('off','disabled',1,'Disabled');
  const cases = [];
  for (const [asked, wanted] of [
    ['shared','qw/shared'], ['paused','qw/paused'], ['generic/shared','generic/shared'],
    ['QW:FLASH','qw/qwen3.8-flash'], ['qw/display','qw/qwen3.8-flash'],
    ['qw:QWEN3.8-FLASH','qw/qwen3.8-flash'], ['qw:standard','qw/qwen3.8-flash'],
    ['disabled',null], ['off/disabled','off/disabled'], ['missing',null],
  ] as const) {
    const {matches, rows} = exactSnapshot(asked);
    const model = await resolveExact(asked);
    expect(model?.id ?? null).toBe(wanted);
    const expected = model ? matches.indexOf(model) : null;
    expect(expected).not.toBe(-1);
    cases.push({request:{id:cases.length,rows},expected});
  }
  if (process.env.PG_PARITY_DIR) await Bun.write(process.env.PG_PARITY_DIR+'/exact.json',JSON.stringify(cases));
});
