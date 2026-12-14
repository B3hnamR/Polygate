import {afterAll,beforeAll,expect,test} from 'bun:test';
import {preserveTestState} from './setup';
const restore=preserveTestState();
process.env.POLYGATE_ADMIN_TOKEN='test-admin-secret';
const {startGateway}=await import('../backend/main');
const {initialSettings,withBuiltIns,settings,models,publicSettings}=await import('../backend/state');
const {workbuddyBase,parseWorkbuddyCatalog}=await import('../backend/workbuddy');
const {routeForProvider}=await import('../backend/transport');
const p=initialSettings().providers.find(p=>p.kind==='workbuddy')!;
const catalog=[
  {id:'cn:example',name:'Example',credits:'x0.10',supports_reasoning:true,context_length:64000,max_output_tokens:4096},
  {id:'cn:video',video_generation:true},
  {id:'cn:image',image_generation:true},
  {id:'global:example',credits:'x0.00',supports_images:true,supports_tool_call:true},
  {id:'cn:paid',paid_variant_of:'cn:example'}
];
let sent='',invalid=false,healthKey:string|null=null;
let savedConfig:any;
const panel=Bun.serve({port:0,hostname:'127.0.0.1',async fetch(req){
  const u=new URL(req.url);
  if(u.pathname==='/healthz'){
    healthKey=req.headers.get('authorization');
    return Response.json({service:'workbuddy2api',healthy:1,total:2,realm_servable:{global:true},other:'omit me'});
  }
  if(req.headers.get('authorization')!=='Bearer fixture-panel-key')return new Response('',{status:401});
  if(u.pathname==='/panel/api/overview')return Response.json({accounts:[{uid:'a',nickname:'Alice',credits:23,other:'omit'}],private:'omit'});
  if(u.pathname==='/panel/api/config'){
    if(req.method==='POST'){savedConfig=await req.json();return Response.json({ok:true});}
    return Response.json({config:{pool:{selection_strategy:'weighted',extra:true},other:'omit'}});
  }
  if(u.pathname==='/panel/api/login/start')return Response.json({url:'https://codebuddy.ai.example.org/',state:'example'});
  if(u.pathname==='/panel/api/credit_history')return Response.json({entries:[{uid:'a',delta:-2},{uid:'b',delta:-3}]});
  if(u.pathname==='/panel/api/accounts/a/group'&&req.method==='POST'&&(await req.json() as any).group==='test')return Response.json({ok:true});
  if(u.pathname==='/v1/models')return Response.json({data:invalid?[{}]:catalog});
  if(u.pathname==='/v1/capacity'&&u.searchParams.get('model')==='global:example')
    return Response.json({model_available_accounts:1,available_accounts:2});
  if(u.pathname!=='/v1/chat/completions')return new Response('',{status:404});
  sent=(await req.json() as any).model;
  const event={id:'chat',choices:[{index:0,delta:{content:'Panel answer'},finish_reason:'stop'}],usage:{prompt_tokens:2,completion_tokens:3}};
  return new Response('data: '+JSON.stringify(event)+'\n\ndata: [DONE]\n\n',{headers:{'content-type':'text/event-stream'}});
}});
let gateway:Awaited<ReturnType<typeof startGateway>>,base='';
const url='http://127.0.0.1:'+panel.port;
const post=(path:string,body:any)=>fetch(base+'/admin/'+path,{method:'POST',headers:{authorization:'Bearer test-admin-secret','content-type':'application/json'},body:JSON.stringify(body)});
beforeAll(async()=>{
  settings.providers=[p];models.clear();settings.routeId='direct';settings.rotate=false;
  settings.routes=[{id:'direct',name:'Direct',kind:'direct',enabled:true,url:'',models:[]}];
  settings.enabled=true;settings.chains=[];
  gateway=await startGateway(0);base='http://127.0.0.1:'+gateway.port;
});
afterAll(async()=>{try{await gateway?.close();}finally{panel.stop(true);restore();}});
test('WorkBuddy account controls limit fields, paths and scheduling changes',async()=>{
  const send=(action:string,data:object={})=>post('workbuddy/accounts',{action,baseUrl:url,apiKey:'fixture-panel-key',...data});
  const result=await (await send('list')).json() as any;
  expect(result.accounts[0]).toMatchObject({name:'Alice',credits:23});
  expect(JSON.stringify(result)).not.toContain('omit');
  expect((await send('login',{site:'intl'})).status).toBe(502);
  expect((await send('pause',{uid:'..'})).status).toBe(400);
  expect((await send('remove',{uid:'a'})).status).toBe(400);
  expect((await send('group',{uid:'a',value:'test'})).status).toBe(200);
  expect(await (await send('history',{uid:'a'})).json()).toMatchObject({entries:[{delta:-2}]});
  expect(await (await send('schedule')).json()).toEqual({strategy:'weighted'});
  expect((await send('saveSchedule',{previous:'sequential',strategy:'weighted'})).status).toBe(409);
  expect((await send('saveSchedule',{previous:'weighted',strategy:'round_robin'})).status).toBe(200);
  expect(savedConfig).toEqual({pool:{selection_strategy:'round_robin',extra:true},other:'omit'});
});
test('WorkBuddy is optional, preserves existing prefixes and rejects malformed catalogs',()=>{
  const existing={...p,kind:'openai' as const,name:'Existing'};
  const migrated=withBuiltIns({...initialSettings(),providers:[existing]});
  expect(migrated.providers.find(x=>x.kind==='workbuddy')).toMatchObject({id:'workbuddy-2',enabled:false});
  expect(migrated.providers).toContain(existing);
  expect(withBuiltIns(migrated)).toBe(migrated);
  expect(workbuddyBase(url+'/panel/')).toBe(url+'/v1');
  expect(workbuddyBase(url+'/proxy/v1/')).toBe(url+'/proxy/v1');
  expect(()=>workbuddyBase(url+'?key=x')).toThrow();
  expect(()=>parseWorkbuddyCatalog({data:[catalog[0],catalog[0]]})).toThrow();
});
test('WorkBuddy inspection, selection, routing and chat preserve region IDs through PolyGate',async()=>{
  const input={baseUrl:url,apiKey:'fixture-panel-key'};
  const inspect=await post('workbuddy/inspect',input);
  expect(inspect.status).toBe(200);
  const preview=await inspect.json() as any;
  expect(preview.health).toMatchObject({healthy:1,total:2,global:true});
  expect(healthKey).toBeNull();
  expect(JSON.stringify(preview)).not.toContain('omit me');
  expect(preview.catalog[1]).toMatchObject({id:'global:example',region:'Global',credits:'x0.00'});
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
  expect(models.has('workbuddy/cn:paid')).toBe(false);
  expect(models.has('workbuddy/cn:image')).toBe(false);
  expect(models.has('workbuddy/cn:video')).toBe(false);
  expect(models.get('workbuddy/global:example')?.images).toBe(true);
  const masked=publicSettings().providers[0];
  expect(masked.apiKey).not.toContain('fixture-panel-key');
  expect((await post('workbuddy/inspect',{baseUrl:url+'/other',apiKey:masked.apiKey})).status).toBe(400);
  expect((await post('providers',{...masked,selected:['global:example']})).status).toBe(200);
  expect((await post('discover',{providerId:p.id})).status).toBe(200);
  expect(models.has('workbuddy/cn:example')).toBe(false);
  const capacity=await post('workbuddy/capacity',{id:'global:example'});
  expect(await capacity.json()).toEqual({available:1,total:2});
  const response=await fetch(base+'/v1/chat/completions',{method:'POST',headers:{authorization:'Bearer '+settings.keys[0].value,'content-type':'application/json'},
    body:JSON.stringify({model:'workbuddy/global:example',messages:[{role:'user',content:'Hello'}]})});
  expect(await response.text()).toContain('Panel answer');
  expect(sent).toBe('global:example');
  settings.chains=[{id:'wb-chain',name:'wb-chain',enabled:true,models:['workbuddy/global:example']}];
  const stream=await fetch(base+'/v1/chat/completions',{method:'POST',headers:{authorization:'Bearer '+settings.keys[0].value,'content-type':'application/json'},
    body:JSON.stringify({model:'wb-chain',stream:true,messages:[{role:'user',content:'Stream'}]})});
  const events=await stream.text();
  expect(events).toContain('Panel answer');
  expect(events).toContain('[DONE]');
  const {metrics}=await import('../backend/metrics');
  const usage=metrics().byProvider.find(row=>row.provider==='workbuddy');
  expect(usage?.requests).toBeGreaterThanOrEqual(2);
  expect(usage?.tokens).toBeGreaterThan(0);
  invalid=true;
  expect((await post('discover',{providerId:p.id})).status).toBe(502);
  expect(models.has('workbuddy/global:example')).toBe(true);
  expect((await post('providers/delete',{id:p.id})).status).toBe(400);
});
