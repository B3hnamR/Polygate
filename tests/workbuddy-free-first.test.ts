import {afterAll,beforeAll,expect,test} from 'bun:test';
import {preserveTestState} from './setup';
const restore=preserveTestState();
process.env.POLYGATE_ADMIN_TOKEN='test-admin-secret';
const {startGateway}=await import('../backend/main');
const {initialSettings,settings,models}=await import('../backend/state');
const {pool}=await import('../backend/workbuddy-accounts');
const {workbuddyCapacity}=await import('../backend/workbuddy');
const p=initialSettings().providers.find(p=>p.kind==='workbuddy')!;
import {buddyFixture,checkinFixture} from './buddy-fixture';
let gateway:Awaited<ReturnType<typeof startGateway>>,base='';
const post=(path:string,body:any)=>fetch(base+'/admin/'+path,{method:'POST',headers:{authorization:'Bearer test-admin-secret','content-type':'application/json'},body:JSON.stringify(body)});
const chat=(key:string,model:string)=>fetch(base+'/v1/chat/completions',{method:'POST',headers:{authorization:'Bearer '+key,'content-type':'application/json'},body:JSON.stringify({model,messages:[{role:'user',content:'Hello'}]})});
const savedCredits=buddyFixture.credits;

beforeAll(async()=>{
  settings.providers=[p];models.clear();settings.routeId='direct';settings.rotate=false;
  settings.routes=[{id:'direct',name:'Direct',kind:'direct',enabled:true,url:'',models:[]}];
  settings.enabled=true;settings.chains=[];
  p.enabled=true;p.routes=undefined;
  gateway=await startGateway(0);base='http://127.0.0.1:'+gateway.port;
  for(const site of ['intl']){
    const {state}=await (await post('workbuddy/accounts',{action:'login',site})).json() as any;
    await post('workbuddy/accounts',{action:'poll',state});
  }
  expect((await post('discover',{providerId:p.id})).status).toBe(200);
});
afterAll(async()=>{
  buddyFixture.credits=savedCredits;checkinFixture.claimed=false;checkinFixture.claims=0;checkinFixture.statusChecks=0;
  try{await gateway?.close();}finally{restore();}
});

test('LRU scheduling rotates to the least recently used WorkBuddy account',async()=>{
  const store=pool();
  const first=store.accounts[0];
  const second={...first,uid:'global:user-2',name:'Second global',history:[...first.history]};
  store.accounts=[first,second];
  for(const a of store.accounts){a.models=['global:example'];a.freeModels=['global:example'];a.credits=45;}
  first.lastUsed=1000;second.lastUsed=2000;
  expect((await post('workbuddy/accounts',{action:'saveSchedule',previous:store.strategy,strategy:'bogus'})).status).toBe(400);
  expect((await post('workbuddy/accounts',{action:'saveSchedule',previous:store.strategy,strategy:'lru'})).status).toBe(200);
  expect(await (await post('workbuddy/accounts',{action:'schedule'})).json()).toEqual({strategy:'lru'});
  const key=settings.keys[0].value;
  expect((await chat(key,'workbuddy/global:example')).status).toBe(200);
  expect(first.lastUsed).toBeGreaterThan(1000);
  expect(second.lastUsed).toBe(2000);
  const stamped=first.lastUsed!;
  expect((await chat(key,'workbuddy/global:example')).status).toBe(200);
  expect(second.lastUsed).toBeGreaterThan(2000);
  expect(first.lastUsed).toBe(stamped);
});

test('Zero-balance WorkBuddy accounts still serve zero-cost catalog models',async()=>{
  const store=pool(),key=settings.keys[0].value;
  for(const a of store.accounts){a.paused=true;}
  const freeOnly={...store.accounts[0],uid:'global:zero',name:'Zero balance',paused:false,credits:0,total:100,
    models:['global:example','global:premium'],freeModels:['global:example'],lastUsed:0,history:[]};
  store.accounts.push(freeOnly);
  expect(workbuddyCapacity(p,'global:example').available).toBe(1);
  expect(workbuddyCapacity(p,'global:premium').available).toBe(0);
  const res=await chat(key,'workbuddy/global:example');
  expect(res.status).toBe(200);
  expect(await res.text()).toContain('Direct answer');
  expect(freeOnly.lastUsed).toBeGreaterThan(0);
  freeOnly.paused=true;
});

test('Pool-wide daily check-in claims once and never exposes tokens',async()=>{
  const store=pool();
  for(const a of store.accounts){a.disabled=false;a.paused=false;}
  checkinFixture.claimed=false;checkinFixture.claims=0;buddyFixture.credits=45;
  const first=await (await post('workbuddy/accounts',{action:'checkin'})).json() as any;
  expect(first.results.length).toBe(store.accounts.filter(a=>!a.disabled).length);
  expect(first.results.filter((r:any)=>r.claimed).length).toBe(1);
  expect(first.results[0]).toMatchObject({claimed:true,credit:50,streak:4});
  expect(checkinFixture.claims).toBe(1);
  expect(buddyFixture.credits).toBe(95);
  const second=await (await post('workbuddy/accounts',{action:'checkin'})).json() as any;
  expect(second.results.some((r:any)=>r.claimed)).toBe(false);
  expect(second.results.every((r:any)=>r.already===true)).toBe(true);
  expect(checkinFixture.claims).toBe(1);
  expect(JSON.stringify([first,second])).not.toContain('test-access');
});

test('Claude Code /v1/messages accepts pg_ keys and never leaks billing headers upstream',async()=>{
  const store=pool();
  for(const a of store.accounts){a.paused=false;a.credits=45;}
  expect((await post('discover',{providerId:p.id})).status).toBe(200);
  const model=models.get('workbuddy/global:example');
  expect(model).toBeTruthy();
  const key=settings.keys[0].value;
  const realFetch=globalThis.fetch;
  const upstream: {headers:Headers;body:any}[]=[];
  globalThis.fetch=Object.assign(async(input:any,init?:any)=>{
    if(String(input instanceof Request?input.url:input).endsWith('/v2/chat/completions'))
      upstream.push({headers:new Headers(init?.headers),body:JSON.parse(String(init?.body))});
    return realFetch(input,init);
  },realFetch) as typeof fetch;
  try{
    const res=await fetch(base+'/v1/messages?beta=true',{method:'POST',headers:{
      'x-api-key':key,'anthropic-version':'2023-06-01','anthropic-beta':'interleaved-thinking-2025-05-14',
      'x-anthropic-billing-header':'cc_version=2.0.0; cc_entrypoint=cli','content-type':'application/json'},
      body:JSON.stringify({model:'workbuddy/global:example',max_tokens:64,system:'Be brief.',
        messages:[{role:'user',content:'Hello Claude Code'}],stream:false})});
    expect(res.status).toBe(200);
    const data=await res.json() as any;
    expect(data.type).toBe('message');
    expect(JSON.stringify(data.content)).toContain('Direct answer');
    expect(upstream.length).toBeGreaterThan(0);
    const last=upstream.at(-1)!;
    expect(last.headers.get('x-anthropic-billing-header')).toBeNull();
    expect(last.headers.get('authorization')).toBe('Bearer test-access');
    expect(last.body.model).toBe('example');
    expect(last.body.stream).toBe(true);
    const streamRes=await fetch(base+'/v1/messages',{method:'POST',headers:{
      'authorization':'Bearer '+key,'anthropic-version':'2023-06-01','content-type':'application/json'},
      body:JSON.stringify({model:'workbuddy/global:example',max_tokens:64,
        messages:[{role:'user',content:'Stream please'}],stream:true})});
    expect(streamRes.status).toBe(200);
    expect(streamRes.headers.get('content-type')).toContain('text/event-stream');
    const sse=await streamRes.text();
    expect(sse).toContain('message_start');
    expect(sse).toContain('message_stop');
    expect(sse).toContain('Direct answer');
    const tokens=await fetch(base+'/v1/messages/count_tokens',{method:'POST',
      headers:{'x-api-key':key,'content-type':'application/json'},body:JSON.stringify({messages:[{role:'user',content:'hi'}]})});
    expect(tokens.status).toBe(200);
    expect(await tokens.json()).toMatchObject({estimated:true});
    const unauth=await fetch(base+'/v1/messages/count_tokens',{method:'POST',
      headers:{'content-type':'application/json'},body:JSON.stringify({messages:[]})});
    expect(unauth.status).toBe(401);
  }finally{globalThis.fetch=realFetch;}
});
