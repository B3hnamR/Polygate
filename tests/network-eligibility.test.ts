import {test,expect} from 'bun:test';
import {eligible} from '../backend/routing/eligibility';
import type {Route} from '../backend/types';

const base:Route={id:'private',name:'private',url:'private',token:'private',kind:'proxy',models:[],enabled:true};

test('Direct consent is independent for spread, standby and explicit lists',()=>{
  const direct:Route={...base,kind:'direct'};
  expect(eligible(direct,'openai','listed',{},10,0)).toBe(true);
  expect(eligible(direct,'openai','standby',{spreadDirect:true},10,0)).toBe(false);
  expect(eligible(direct,'openai','spread',{allowDirect:true},10,0)).toBe(false);
  expect(eligible(direct,'openai','last',{allowDirect:true},10,0)).toBe(true);
  expect(eligible({...direct,enabled:false},'openai','listed',{},10,0)).toBe(false);
});

test('allowance expiry is scoped and cooldown expiry is inclusive',()=>{
  const route={...base,exhaustedUntil:11,cooldownUntil:10};
  expect(eligible(route,'free','listed',{},10,0)).toBe(false);
  expect(eligible(route,'openai','listed',{},10,0)).toBe(true);
  expect(eligible(route,'kilo','listed',{},10,11)).toBe(false);
  expect(eligible(route,'kilo','listed',{},11,11)).toBe(true);
  expect(eligible(route,'free','listed',{},11,0)).toBe(true);
  expect(eligible(route,'openai','listed',{},9,0)).toBe(false);
});

test('provider restrictions apply independently of explicit pool consent',()=>{
  const pool={...base,id:'proxy-pool'};
  expect(eligible(pool,'openai','standby',{},10,0)).toBe(false);
  expect(eligible(pool,'openai','listed',{},10,0)).toBe(true);
  expect(eligible({...pool,only:'free'},'openai','listed',{},10,0)).toBe(false);
});

test('eligibility projection excludes route identity and rejects invalid library replies',()=>{
  expect(eligible(base,'openai','listed',{},10,0,bytes=>{
    expect(bytes.toString()).not.toContain('private');
    return 1;
  })).toBe(true);
  for(const code of [NaN,-1,2])expect(()=>eligible(base,'free','spread',{},10,0,()=>code)).toThrow('Invalid network');
});
