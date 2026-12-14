export const qFixture={remaining:120,offline:false,rejectOnce:false,id:'first',verifier:'',base:'https://api1.qwenwork.ai',refreshes:0,mints:0,exchanges:0,limited:'',last:'',holdPolls:0};
export function qResponse(url:URL,init?:RequestInit){
  const headers=new Headers(init?.headers);
  const auth=headers.get('authorization');
  const path=url.pathname;
  const body=JSON.parse(String(init?.body||'{}'));
  const fail=()=>new Response('',{status:401});
  if(url.hostname==='gateway.qwenwork.ai'){
    if(path==='/api/v1/deviceToken/poll'){
      qFixture.verifier=url.searchParams.get('verifier')||'';
      if(qFixture.holdPolls>0){qFixture.holdPolls--;return Response.json({});}
      return Response.json({user_id:qFixture.id,user_name:'Fixture '+qFixture.id,token:'device-'+qFixture.id,refresh_token:'refresh-'+qFixture.id,expires_in:3600});
    }
    if(path==='/api/v1/deviceToken/refresh'){
      qFixture.refreshes++;return Response.json({device_token:body.refresh_token.replace('refresh-','device-'),expires_in:3600});
    }
    if(!auth?.startsWith('Bearer device-'))return fail();
    if(path==='/api/v1/adapter/user/balance')return Response.json({data:{balance:75,token:'private'}});
    if(path==='/api/v1/adapter/user/account-context')return Response.json({data:{plan:{name:'Example plan'},quota:{remaining:qFixture.remaining,total:200}}});
    if(path==='/api/desktop/chat-modes'&&qFixture.offline)return new Response('',{status:503});
    if(path==='/api/desktop/chat-modes')return Response.json({catalog:[
      {key:'chat',enable:true,max_input_tokens:1000},
      {key:'chat',frontier:true,max_input_tokens:64000,is_vl:true,price_factor:0.2},
      {key:'hidden',enable:false},{key:'messages',format:'anthropic/messages',max_input_tokens:32000}
    ]});
    if(path==='/api/desktop-sessions'){
      qFixture.mints++;
      return Response.json({access_token:auth.slice(7).replace('device-','maas-'),base_url:qFixture.base,session_id:body.session_id,ttl_ms:7200000});
    }
    return fail();
  }
  if(!auth?.startsWith('Bearer maas-')||!headers.has('x-session-id'))return fail();
  qFixture.last=auth.slice('Bearer maas-'.length);
  if(path==='/v1/access-tokens/exchange'){
    qFixture.exchanges++;return Response.json({access_token:auth.slice(7),expires_at:Math.floor(Date.now()/1000)+3600});
  }
  if(qFixture.rejectOnce){qFixture.rejectOnce=false;return fail();}
  if(qFixture.limited===qFixture.last)return new Response('quota exhausted',{status:402});
  const stream=(events:any[])=>new Response(events.map(e=>'data: '+(typeof e==='string'?e:JSON.stringify(e))+'\n\n').join(''),{headers:{'content-type':'text/event-stream'}});
  if(path==='/v1/chat/completions'&&body.model==='chat')return stream([
    {id:'chat',choices:[{index:0,delta:{content:'Chat answer'},finish_reason:'stop'}],usage:{prompt_tokens:2,completion_tokens:3}},'[DONE]']);
  if(path==='/v1/messages'&&body.model==='messages'&&headers.get('anthropic-version'))return stream([
    {type:'message_start',message:{id:'fixture',usage:{input_tokens:2}}},
    {type:'content_block_start',index:0,content_block:{type:'text',text:''}},
    {type:'content_block_delta',index:0,delta:{type:'text_delta',text:'Messages answer'}},
    {type:'content_block_stop',index:0},{type:'message_delta',delta:{stop_reason:'end_turn'},usage:{output_tokens:3}},{type:'message_stop'}]);
  return fail();
}
