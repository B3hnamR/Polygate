import {afterAll,beforeAll,expect,test} from 'bun:test';
import {preserveTestState} from './setup';
const restore=preserveTestState();
process.env.POLYGATE_ADMIN_TOKEN='test-admin-secret';
const {startGateway}=await import('../backend/main');
const {initialSettings,withBuiltIns,settings,models,publicSettings}=await import('../backend/state');
const {parseWorkbuddyCatalog}=await import('../backend/providers/workbuddy/provider');
const {routeForProvider}=await import('../backend/transport');
const p=initialSettings().providers.find(p=>p.kind==='workbuddy')!;
import {buddyFixture} from './buddy-fixture';
let gateway:Awaited<ReturnType<typeof startGateway>>,base='';
const post=(path:string,body:any)=>fetch(base+'/admin/'+path,{method:'POST',headers:{authorization:'Bearer test-admin-secret','content-type':'application/json'},body:JSON.stringify(body)});
beforeAll(async()=>{
  settings.providers=[p];models.clear();settings.routeId='direct';settings.rotate=false;
  settings.routes=[{id:'direct',name:'Direct',kind:'direct',enabled:true,url:'',models:[]}];
  settings.enabled=true;settings.chains=[];
  gateway=await startGateway(0);base='http://127.0.0.1:'+gateway.port;
});
afterAll(async()=>{try{await gateway?.close();}finally{restore();}});
test('WorkBuddy direct sign-in, credit history and scheduling',async()=>{
  settings.workbuddy=undefined;
  const send=(action:string,data:object={})=>post('workbuddy/accounts',{action,...data});
  for(const site of ['cn','intl']){
    const {state}=await (await send('login',{site})).json() as any;
    expect(state).not.toBe('test');
    expect(await (await send('poll',{state})).json()).toEqual({done:true});
    expect((await send('poll',{state})).status).toBe(400);
  }
  const result=await (await send('list')).json() as any;
  const uid='global:user-1';
  expect(result.accounts[0].credits).toBe(20);
  expect(result.accounts[1]).toMatchObject({uid,credits:45});
  expect(JSON.stringify([result,publicSettings()])).not.toContain('test-access');
  buddyFixture.credits=42;
  expect((await send('balance',{uid})).status).toBe(200);
  expect(await (await send('history',{uid})).json()).toMatchObject({entries:[{delta:-3}]});
  expect((await send('group',{uid,value:'test'})).status).toBe(200);
  expect((await send('saveSchedule',{previous:'sequential',strategy:'weighted'})).status).toBe(409);
  expect((await send('saveSchedule',{previous:'weighted',strategy:'round_robin'})).status).toBe(200);
  expect(await (await send('schedule')).json()).toEqual({strategy:'round_robin'});
  const login=await (await send('login',{site:'intl'})).json() as any;
  await send('cancel',login);
  expect((await send('poll',login)).status).toBe(400);
  const {pool,authorize}=await import('../backend/providers/workbuddy/accounts');
  const account=pool().accounts[1];account.expires=0;
  await Promise.all([authorize(account,'direct'),authorize(account,'direct')]);
  expect(buddyFixture.refreshes).toBe(1);
  expect(account.refresh).toBe('test-refresh');
});
test('WorkBuddy is optional, preserves existing prefixes and rejects malformed catalogs',()=>{
  const existing={...p,kind:'openai' as const,name:'Existing'};
  const migrated=withBuiltIns({...initialSettings(),providers:[existing]});
  expect(migrated.providers.find(x=>x.kind==='workbuddy')).toMatchObject({id:'workbuddy-2',enabled:false});
  expect(migrated.providers).toContain(existing);
  expect(withBuiltIns(migrated)).toBe(migrated);
  const old=withBuiltIns({...initialSettings(),providers:[{...p,baseUrl:'http://localhost:7863/v1',enabled:true,apiKey:'legacy'}]});
  expect(old.providers.find(x=>x.kind==='workbuddy')).toMatchObject({enabled:false,apiKey:''});
  const catalog=[{id:'cn:example'}];
  expect(()=>parseWorkbuddyCatalog({data:[catalog[0],catalog[0]]})).toThrow();
});
test('WorkBuddy inspection, selection, routing and chat preserve region IDs through PolyGate',async()=>{
  const input={};
  const inspect=await post('workbuddy/inspect',input);
  expect(inspect.status).toBe(200);
  const preview=await inspect.json() as any;
  expect(preview.health).toMatchObject({healthy:2,total:2,global:true});

  expect(JSON.stringify(preview)).not.toContain('omit me');
  expect(preview.catalog.find((m:any)=>m.id==='global:example')).toMatchObject({id:'global:example',region:'Global',credits:'x0.00'});
  expect(p.enabled).toBe(false);
  expect((await post('providers',{...p,...input,enabled:true,routes:{ids:['direct']}})).status).toBe(200);
  expect(routeForProvider(p,'',true).id).toBe('direct');
  const route={id:'wb-test',kind:'proxy' as const,name:'Fixture',url:'http://127.0.0.1:1',enabled:true,models:[]};
  settings.routes.push(route);
  expect((await post('providers',{...publicSettings().providers[0],routes:{ids:[route.id]}})).status).toBe(200);
  expect(routeForProvider(p,'global:example',true).id).toBe(route.id);
  p.routes!.paused=[route.id];
  expect((await post('workbuddy/inspect',{})).status).toBe(503);
  expect((await post('providers',{...publicSettings().providers[0],routes:{ids:['direct']}})).status).toBe(200);
  expect((await post('discover',{providerId:p.id})).status).toBe(200);
  expect(models.get('workbuddy/cn:example')).toMatchObject({context:64000,output:4096,reasoning:true});
  expect(models.has('workbuddy/cn:premium')).toBe(false);
  expect(models.has('workbuddy/cn:image')).toBe(false);
  expect(models.has('workbuddy/cn:video')).toBe(false);
  expect(models.get('workbuddy/global:example')?.images).toBe(true);
  const masked=publicSettings().providers[0];
  expect(masked.apiKey).toBe('');
  expect((await post('providers',{...masked,selected:['global:example']})).status).toBe(200);
  expect((await post('discover',{providerId:p.id})).status).toBe(200);
  expect(models.has('workbuddy/cn:example')).toBe(false);
  const capacity=await post('workbuddy/capacity',{id:'global:example'});
  expect(await capacity.json()).toEqual({available:1,total:2});
  const response=await fetch(base+'/v1/chat/completions',{method:'POST',headers:{authorization:'Bearer '+settings.keys[0].value,'content-type':'application/json'},
    body:JSON.stringify({model:'workbuddy/global:example',messages:[{role:'user',content:'Hello'}]})});
  expect(await response.text()).toContain('Direct answer');
  expect(buddyFixture.sent).toBe('example');
  settings.chains=[{id:'wb-chain',name:'wb-chain',enabled:true,models:['workbuddy/global:example']}];
  const stream=await fetch(base+'/v1/chat/completions',{method:'POST',headers:{authorization:'Bearer '+settings.keys[0].value,'content-type':'application/json'},
    body:JSON.stringify({model:'wb-chain',stream:true,messages:[{role:'user',content:'Stream'}]})});
  const events=await stream.text();
  expect(events).toContain('Direct answer');
  expect(events).toContain('[DONE]');
  const {metrics}=await import('../backend/metrics');
  const usage=metrics().byProvider.find(row=>row.provider==='workbuddy');
  expect(usage?.requests).toBeGreaterThanOrEqual(2);
  expect(usage?.tokens).toBeGreaterThan(0);
  buddyFixture.invalid=true;
  expect((await post('discover',{providerId:p.id})).status).toBe(502);
  expect(models.has('workbuddy/global:example')).toBe(true);
  expect((await post('providers/delete',{id:p.id})).status).toBe(400);

  // Token-limited keys work with WorkBuddy through GenerationAccounting and respect model.output ceiling.
  buddyFixture.invalid=false;
  const limitedKey={id:'wb-lim',name:'limited',value:'pg_wb_lim',enabled:true,limit:0,budget:5000,models:[]};
  settings.keys.push(limitedKey);
  try{
    const lim=await fetch(base+'/v1/chat/completions',{method:'POST',headers:{authorization:'Bearer pg_wb_lim','content-type':'application/json'},
      body:JSON.stringify({model:'workbuddy/global:example',max_tokens:128,messages:[{role:'user',content:'Budgeted hello'}]})});
    expect(lim.status).toBe(200);
    expect(await lim.text()).toContain('Direct answer');
  }finally{
    settings.keys=settings.keys.filter(x=>x.id!=='wb-lim');
  }
});
