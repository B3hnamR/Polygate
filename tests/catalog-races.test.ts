import { test, expect } from 'bun:test';
import { preserveTestState } from './setup';
import { models, settings, saveModel } from '../backend/state';
import { applyCatalog, catalogConfig } from '../backend/routing/catalog';
import type { Model, Provider } from '../backend/types';

function setup() {
  const p: Provider = {id:'sample', kind:'openai', name:'Sample', baseUrl:'http://localhost',
    apiKey:'', models:[], enabled:true, routeId:'direct'};
  settings.providers = [p];
  const m: Model = {id:'sample/old', upstreamId:'old', providerId:p.id, name:'Old',
    checkedAt:0, state:'available', cooldownUntil:0, latency:3, score:70, priority:50,
    tools:true, reasoning:true, error:'', context:2048, output:0, failCount:0};
  saveModel(m);
  return {p,m};
}

test('editing the provider while refreshing discards the old catalog response', async () => {
  const restore = preserveTestState();
  try {
    const {p,m} = setup();
    const refresh = applyCatalog(p,catalogConfig(p),['new'],true,()=>undefined);
    p.selected = ['old'];
    await refresh;
    expect(models.get(m.id)).toBe(m);
    expect(models.has('sample/new')).toBe(false);
  } finally { restore(); }
});

test('a concurrent success protects a model omitted from a partial catalog', async () => {
  const restore = preserveTestState();
  try {
    const {p,m} = setup();
    const refresh = applyCatalog(p,catalogConfig(p),['new'],true,()=>undefined);
    m.checkedAt = Date.now();
    saveModel(m);
    await refresh;
    expect(models.get(m.id)?.state).toBe('available');
    expect(models.has('sample/new')).toBe(true);
  } finally { restore(); }
});

test('invalid partial catalog cannot change saved model availability', async () => {
  const restore = preserveTestState();
  try {
    const {p,m} = setup();
    await expect(applyCatalog(p,catalogConfig(p),[null,{}],true,()=>undefined)).rejects.toThrow('empty catalog');
    expect(models.get(m.id)?.state).toBe('available');
  } finally { restore(); }
});

test('refresh preserves learned ceilings and manual ranking but accepts a smaller advertised cap',async()=>{
  const restore=preserveTestState();
  try {
    const {learnOutput}=await import('../backend/state');
    const {p,m}=setup();
    await learnOutput(m,4096);
    await applyCatalog(p,catalogConfig(p),[{id:'old',maxOutput:8192}],true,()=>undefined);
    expect(models.get(m.id)).toMatchObject({output:4096,learnedOutput:4096,priority:50,score:70});
    await applyCatalog(p,catalogConfig(p),[{id:'old',maxOutput:1024}],true,()=>undefined);
    expect(models.get(m.id)?.output).toBe(1024);
  }finally{restore();}
});

test('a later discovery invalidates an older response and route edits invalidate both',async()=>{
  const restore=preserveTestState();
  try{
    const {beginCatalog}=await import('../backend/routing/catalog');
    const {p}=setup();
    const older=beginCatalog(p);
    const pending=applyCatalog(p,older.config,['stale'],true,()=>undefined,older.current);
    const newer=beginCatalog(p);
    await pending;
    await applyCatalog(p,newer.config,['latest'],true,()=>undefined,newer.current);
    await applyCatalog(p,older.config,['late'],true,()=>undefined,older.current);
    expect(models.has('sample/latest')).toBe(true);
    expect(models.has('sample/stale')).toBe(false);
    expect(models.has('sample/late')).toBe(false);
    p.routeId='different';
    expect(newer.current()).toBe(false);
  }finally{restore();}
});

test('an output learned while metadata is pending wins over a stale response',async()=>{
  const restore=preserveTestState();
  try{
    const {learnOutput}=await import('../backend/state');
    const {p,m}=setup();
    const refresh=applyCatalog(p,catalogConfig(p),[{id:'old',maxOutput:8192}],true,()=>undefined);
    await learnOutput(m,1024);
    await refresh;
    expect(models.get(m.id)?.output).toBe(1024);
  }finally{restore();}
});
