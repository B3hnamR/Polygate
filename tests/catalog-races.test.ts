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
