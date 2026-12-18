import {test,expect} from 'bun:test';
import {createHash} from 'node:crypto';
import {preserveTestState} from './setup';
import {qFixture} from './qwenwork-fixture';
import {initialSettings,settings,publicSettings,redactError,models,withBuiltIns} from '../backend/state';
import {startGateway} from '../backend/main';
import {qPool,qSession,startLogin,pollLogin} from '../backend/providers/qwenwork/auth';
import {qwenApiHeaders,qwenMessages} from '../backend/providers/qwenwork/provider';
import {toOpenAI} from '../backend/providers/zai/provider';

test('QwenWork browser sign-in, model sessions, protocols, quota failover and routes',async()=>{
  const restore=preserveTestState();
  const old=process.env.POLYGATE_ADMIN_TOKEN;
  process.env.POLYGATE_ADMIN_TOKEN='test-qwen-admin';
  const p=initialSettings().providers.find(p=>p.kind==='qwenwork')!;
  expect(p.enabled).toBe(false);
  expect(withBuiltIns({...initialSettings(),providers:[{...p,kind:'openai'}]}).providers.find(x=>x.kind==='qwenwork')?.id).toBe('qwenwork-2');
  settings.qwenwork=undefined;settings.providers=[p];models.clear();settings.routeId='direct';settings.rotate=false;
  settings.routes=[{id:'direct',name:'Direct',kind:'direct',enabled:true,url:'',models:[]}];
  settings.enabled=true;settings.chains=[];
  const gw=await startGateway(0);
  try{
    const base='http://127.0.0.1:'+gw.port;
    const post=(path:string,data:any,key='test-qwen-admin')=>fetch(base+path,{method:'POST',headers:{authorization:'Bearer '+key,'content-type':'application/json'},body:JSON.stringify(data)});
    const send=(action:string,data:object={})=>post('/admin/qwenwork/accounts',{action,...data});
    for(const id of ['first','second']){
      qFixture.id=id;
      const login=await (await send('login')).json() as any;
      const cb=new URL(new URL(login.url).searchParams.get('oauth_callback')!);
      expect(cb.origin).toBe('https://gateway.qwenwork.ai');
      expect(await (await send('poll',{state:login.state})).json()).toEqual({done:true});
      expect(createHash('sha256').update(qFixture.verifier).digest('base64url')).toBe(cb.searchParams.get('challenge')!);
      expect((await send('poll',{state:login.state})).status).toBe(400);
    }
    const a=qPool().accounts[0];
    const opts=await (await send('settings')).json() as any;
    expect((await send('saveSettings',{options:{...opts,paceMs:-1}})).status).toBe(400);
    expect((await send('saveSettings',{options:{...opts,paceMs:100,loginMinutes:7}})).status).toBe(200);
    const wrong=await (await send('login',{uid:'first'})).json() as any;
    expect(wrong.timeout).toBe(420000);
    expect((await send('poll',{state:wrong.state})).status).toBe(409);
    expect(a.credits).toBe(120);
    expect(await (await send('checkBalance',{uid:'first'})).json()).toEqual({balance:{balance:75}});
    expect((await send('saveSchedule',{previous:'failover',strategy:'round_robin'})).status).toBe(200);
    expect((await send('saveSchedule',{previous:'round_robin',strategy:'failover'})).status).toBe(200);
    const cancel=await (await send('login')).json() as any;
    await send('cancel',{state:cancel.state});
    expect((await send('poll',{state:cancel.state})).status).toBe(400);
    a.expires=0;
    expect((await post('/admin/providers',{...p,enabled:true,routes:{ids:['direct']}})).status).toBe(200);
    expect((await post('/admin/discover',{providerId:p.id})).status).toBe(200);
    expect(qFixture.refreshes).toBe(1);
    expect(models.get('qwenwork/chat')).toMatchObject({images:true,context:64000});
    expect(models.has('qwenwork/hidden')).toBe(false);
    p.routes!.paused=['direct'];
    expect((await post('/admin/qwenwork/inspect',{})).status).toBe(503);
    p.routes!.paused=[];
    qFixture.base='https://api1.qwenwork.ai.invalid';
    await expect(qSession(a,'direct')).rejects.toThrow('endpoint');
    qFixture.base='https://api1.qwenwork.ai';
    await Promise.all([qSession(a,'direct'),qSession(a,'direct')]);
    expect(qFixture.mints).toBe(2);
    a.session!.expires=0;await qSession(a,'direct');expect(qFixture.exchanges).toBe(1);
    const exposed=JSON.stringify([publicSettings(),await (await send('list')).json(),redactError('refresh-first maas-first device-first')]);
    for(const secret of ['device-first','refresh-first','maas-first'])expect(exposed).not.toContain(secret);
    const chat=async(model:string,stream=false)=>(await post('/v1/chat/completions',{model,stream,messages:[{role:'user',content:'Hi'}]},settings.keys[0].value)).text();
    qFixture.rejectOnce=true;
    expect(await chat('qwenwork/chat')).toContain('Chat answer');
    expect(qFixture.mints).toBe(3);
    expect(qFixture.last).toBe('first');
    settings.chains=[{id:'qw-chain',name:'qw-chain',enabled:true,models:['qwenwork/messages']}];
    const events=await chat('qw-chain',true);
    expect(events).toContain('Messages answer');expect(events).toContain('[DONE]');
    const info=await (await send('details',{uid:'first'})).json() as any;
    expect(info.usage.requests).toBeGreaterThanOrEqual(2);
    expect(info.usage.output).toBeGreaterThan(0);
    expect(info.problems[0].code).toBe(401);
    await send('saveSchedule',{previous:'failover',strategy:'round_robin'});
    await chat('qwenwork:CHAT');expect(qFixture.last).toBe('second');
    await chat('qwenwork/chat');expect(qFixture.last).toBe('first');
    await send('next');await chat('qwenwork/chat');expect(qFixture.last).toBe('second');
    await send('saveSchedule',{previous:'round_robin',strategy:'failover'});
    await chat('qwenwork/chat');expect(qFixture.last).toBe('second');
    qFixture.remaining=0;await send('balance',{uid:'second'});
    await chat('qwenwork/chat');expect(qFixture.last).toBe('first');
    qFixture.remaining=120;
    const {refreshQwen}=await import('../backend/providers/qwenwork/auth');
    await refreshQwen();expect(qPool().accounts[1].exceeded).toBe(false);
    qFixture.offline=true;
    const catalog=await (await post('/admin/qwenwork/inspect',{})).json() as any;
    expect(catalog.catalog[0].source).toBe('Cached');
    qFixture.offline=false;
    const {qwenModels}=await import('../backend/providers/qwenwork/provider');
    const {fallbackModels,qwenAlias}=await import('../backend/providers/qwenwork/options');
    const fallback=qwenModels({catalog:fallbackModels});
    expect(fallback).toHaveLength(10);
    expect(fallback.find(x=>x.id==='glm-5.3')).toMatchObject({toggle:true,effort:'low',aliases:['pro']});
    const alias={...models.get('qwenwork/chat')!,upstreamId:'qwen3.8-flash',id:'qwenwork/qwen3.8-flash'};
    expect(qwenAlias('qwenwork/flash',[alias])).toBe(alias);
    expect(qwenAlias('flash',[alias])).toBeUndefined();
    const key=settings.keys[0];
    const access=key.models;
    try{
      key.models=['qwenwork/messages'];
      const denied=await post('/v1/chat/completions',{model:'qwenwork:CHAT',messages:[{role:'user',content:'Hi'}]},key.value);
      expect(denied.status).toBe(403);
      await denied.body?.cancel();
    }finally{key.models=access;}
    qFixture.limited='first';
    expect(await chat('qwenwork/chat')).toContain('Chat answer');
    expect(qFixture.last).toBe('second');expect(a.cooldown).toBeGreaterThan(Date.now());
    expect(await (await post('/admin/qwenwork/capacity',{id:'chat'})).json()).toEqual({available:1,total:2});
    qFixture.remaining=0;await send('balance',{uid:'second'});
    expect(await (await post('/admin/qwenwork/capacity',{id:'chat'})).json()).toEqual({available:0,total:2});
    await send('invalidate',{uid:'second'});expect(qPool().accounts[1].session).toBeUndefined();
    await send('remove',{uid:'second'});expect(qPool().accounts).toHaveLength(1);
  }finally{
    await gw.close();restore();
    if(old===undefined)delete process.env.POLYGATE_ADMIN_TOKEN;else process.env.POLYGATE_ADMIN_TOKEN=old;
  }
});
test('QwenWork Messages maps system, vision and tool results',()=>{
  const body=qwenMessages('messages',{messages:[{role:'system',content:'Be brief'},{role:'user',content:[{type:'image_url',image_url:{url:'https://example.com/image'}}]},
    {role:'assistant',tool_calls:[{id:'abc',function:{name:'weather',arguments:'{}'}},{id:'arr',function:{name:'list',arguments:'[1,2]'}}]},{role:'tool',tool_call_id:'abc',content:''},{role:'user',content:''}]});
  expect(body.system[0].text).toBe('Be brief');expect(body.messages[0].content[0].type).toBe('image');
  expect(body.messages[1].content[0].type).toBe('tool_use');
  expect(body.messages[1].content[1].input).toEqual({value:[1,2]});
  expect(body.messages[2].content[0].tool_use_id).toBe('abc');
  expect(body.messages[2].content[0].content).toEqual([{type:'text',text:''}]);
  expect(body.messages[2].content[1]).toEqual({type:'text',text:''});
});

test('QwenWork WAF headers, timeout override, re-auth metadata preservation and stream provider label',async()=>{
  const openHeaders=qwenApiHeaders('tok','sess-1',false);
  expect(openHeaders['user-agent']).toContain('4.0.23');
  expect(openHeaders['x-mm-client-request-source']).toBe('qwenwork_desktop');
  expect(openHeaders['x-mm-device-type']).toBe('windows');
  expect(openHeaders['x-session-affinity']).toMatch(/^ses_/);
  expect(openHeaders['x-mm-client-trace-id']).toMatch(/^[a-f0-9]{32}$/);
  const anthHeaders=qwenApiHeaders('tok','sess-1',true);
  expect(anthHeaders['user-agent']).toContain('4.0.27');
  expect(anthHeaders['anthropic-beta']).toContain('interleaved-thinking-2025-05-14');

  const badStream=new Response('data: not-json\n\n').body!;
  await expect(new Response(toOpenAI(badStream,'qwen4-max',undefined,true,'QwenWork')).text()).rejects.toThrow('QwenWork returned malformed SSE data.');

  const restore=preserveTestState();
  try{
    const p=initialSettings().providers.find(x=>x.kind==='qwenwork')!;
    settings.providers=[p];
    settings.routes=[{id:'direct',name:'Direct',kind:'direct',enabled:true,url:'',models:[]}];
    settings.routeId='direct';
    settings.qwenwork={accounts:[{uid:'first',name:'First',token:'old',refresh:'old-r',expires:Date.now()+60000,paused:false,disabled:true,group:'team',remark:'keep me',credits:50,total:100,history:[],plan:'Pro',balance:{balance:50}}],strategy:'failover'};
    const login=startLogin(p,'first','direct',20*60000);
    expect(login.timeout).toBe(20*60000);
    qFixture.id='first';
    const done=await pollLogin(login.state);
    expect(done).toMatchObject({done:true,uid:'first'});
    expect(qPool().accounts[0]).toMatchObject({disabled:false,group:'team',remark:'keep me',balance:{balance:50}});
  }finally{restore();}
});
