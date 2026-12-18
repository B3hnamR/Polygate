// Run alone so the scripted pipe cannot affect other Bun test files.
import { afterAll, expect, mock, test } from 'bun:test';
import { preserveTestState } from '../tests/setup';
import { models, settings } from '../backend/state';
import { referenceRetry } from '../backend/routing/retry';

const restore = preserveTestState();
afterAll(restore);
const listeners = new Map<string, (reply:string) => void>();
let responses: unknown[] = [];
mock.module('../backend/native-pipe', () => ({
  nativeEnabled:true,
  listen:(id:string, fn:(reply:string) => void) => listeners.set(id, fn),
  forget:(id:string) => listeners.delete(id),
  sendFrame:(channel:string, frame:{id:number}) => {
    const reply = responses.shift();
    if(reply===undefined)return;
    listeners.get(channel.slice(2) + frame.id)?.(JSON.stringify(reply));
  },
}));
const { previewRouting } = await import('../backend/routing/preview');
const { chosenModels } = await import('../backend/routing/select');
const needs = {tools:false, images:false, tokens:0};

models.clear();
settings.providers = [{id:'demo', name:'Demo', kind:'openai', enabled:true,
  baseUrl:'http://127.0.0.1', models:[], apiKey:'', routeId:'direct'}];
settings.routes = [{id:'direct', kind:'direct', name:'Direct', enabled:true, url:'', models:[]}];
settings.chains = [{id:'c', name:'team', enabled:true, models:['demo/1','auto']}];
for (let i=0; i<3; i++) {
  const id = 'demo/'+i;
  models.set(id, {id, providerId:'demo', name:id, upstreamId:'shared', state:'available',
    tools:true, reasoning:false, failCount:0, cooldownUntil:0, checkedAt:0, priority:i,
    latency:50, score:60, context:4096, output:0, error:''});
}

test('explicit upstream lookup shares the native result', async () => {
  responses = [2,2];
  const preview = await previewRouting('shared', undefined, needs);
  const live = await chosenModels('shared', undefined, needs, []);
  expect(preview.steps[0].model).toBe('demo/2');
  expect(live.picks[0].id).toBe(preview.steps[0].model);
});

test('native order wins over reference ranking and repeated chain entries', async () => {
  const plan = {picks:[1,2,0], retry:referenceRetry(true,3),
    reports:[{selected:[2,1,0], skipped:[], extra:0, relaxed:false}]};
  responses = [plan,plan];
  const preview = await previewRouting('team', undefined, needs);
  const live = await chosenModels('team', undefined, needs, []);
  const attempts = preview.steps.filter(s => ['try','backup'].includes(s.status));
  expect(attempts.map(s => s.model)).toEqual(live.picks.map(m => m.id));
  expect(live.picks.map(m => m.id)).toEqual(['demo/1','demo/2','demo/0']);
  expect(preview.sent).toBe(false);
  expect(listeners.size).toBe(0);
});

test('malformed indices and unauthorized retry policies fail closed', async () => {
  responses = [99, {picks:[0,1], retry:referenceRetry(true,2),
    reports:[{selected:[0,1], skipped:[], extra:0, relaxed:false}]}];
  await expect(previewRouting('shared', undefined, needs)).rejects.toThrow('lookup unavailable');
  await expect(previewRouting('auto', undefined, needs)).rejects.toThrow('selection unavailable');
  expect(listeners.size).toBe(0);
});

test('cancelled exact and automatic lookups drop pending listeners',async()=>{
  for(const name of ['auto','shared']){
    const controller=new AbortController();
    const pending=chosenModels(name,undefined,needs,[],controller.signal);
    expect(listeners.size).toBe(1);
    controller.abort(new Error('client left'));
    await expect(pending).rejects.toThrow('client left');
    expect(listeners.size).toBe(0);
  }
});
