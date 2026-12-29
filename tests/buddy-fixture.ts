export const buddyFixture={invalid:false,refreshes:0,sent:'',credits:45};
export const checkinFixture={tokens:new Set<string>(),claimed:new Set<string>(),inactive:new Set<string>(),claims:0,statusChecks:0};
export function buddyResponse(url:URL,init?:RequestInit){
  const cn=url.hostname.endsWith('.cn')||url.hostname==='copilot.tencent.com';
  const json=(data:any)=>Response.json({code:0,data});
  const headers=new Headers(init?.headers);
  if(url.pathname==='/v2/plugin/auth/state')return json({authUrl:'https://www.codebuddy.ai/login',state:'test'});
  if(url.pathname==='/v2/plugin/auth/token')return json({accessToken:'test-access',refreshToken:'test-refresh',expiresIn:3600});
  const auth=headers.get('authorization')||'';
  if(auth!=='Bearer test-access'&&!checkinFixture.tokens.has(auth))return Response.json({}, {status:401});
  if(url.pathname==='/v2/plugin/login/account')return json({uid:'user-1',nickname:'Test account'});
  if(url.pathname==='/v2/plugin/auth/token/refresh'&&headers.get('x-refresh-token')==='test-refresh'){buddyFixture.refreshes++;return json({accessToken:'test-access',expiresIn:3600});}
  if(headers.has('x-refresh-token'))throw new Error('Refresh token leaked');
  if(url.pathname==='/v3/config')return json({models:buddyFixture.invalid?[{}]:[
    {id:'example',credits:cn?'x0.10':'x0.00',maxInputTokens:64000,maxOutputTokens:4096,supportsReasoning:true,supportsImages:true},
    {id:'video',videoGeneration:true},{id:'image',imageGeneration:true},{id:'premium',paidVariantOf:'example'}]});
  if(url.pathname==='/billing/meter/get-user-resource-summary')return json({Packages:[{CycleRemainCapacity:buddyFixture.credits,CycleTotalCapacity:100}]});
  if(url.pathname==='/v2/billing/meter/get-user-resource')return json({Response:{Data:{Accounts:[{CapacityRemain:20,CapacitySize:80}]}}});
  if(url.pathname==='/v2/billing/meter/checkin-activity-status'){checkinFixture.statusChecks++;return json({active:!checkinFixture.inactive.has(auth),today_checked_in:checkinFixture.claimed.has(auth),streak_days:3});}
  if(url.pathname==='/v2/billing/meter/daily-checkin'){
    if(checkinFixture.claimed.has(auth))return Response.json({code:40001,msg:'Already checked in'});
    checkinFixture.claimed.add(auth);checkinFixture.claims++;buddyFixture.credits+=50;return json({credit:50,streak_days:4});
  }
  if(url.pathname!=='/v2/chat/completions')return new Response('',{status:404});
  buddyFixture.sent=JSON.parse(String(init?.body)).model;
  const event={id:'chat',choices:[{index:0,delta:{content:'Direct answer'},finish_reason:'stop'}],usage:{prompt_tokens:2,completion_tokens:3}};
  return new Response('data: '+JSON.stringify(event)+'\n\ndata: [DONE]\n\n',{headers:{'content-type':'text/event-stream'}});
}
