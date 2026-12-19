import {test,expect} from 'bun:test';
import {settings} from '../backend/state';
import {callTool,mcpConfig,saveServers,serverStatus,settle,stopMcp} from '../backend/mcp';

test('an older MCP list response cannot overwrite a newer tool catalog',async()=>{
  const saved=settings.mcp;
  let lists=0;
  let release!:()=>void;
  const slow=new Promise<void>(resolve=>{release=resolve;});
  let sent=false;
  const endpoint=Bun.serve({hostname:'127.0.0.1',port:0,async fetch(req){
    if(req.method!=='POST')return new Response(null,{status:204});
    const message:any=await req.json();
    if(message.id===undefined)return new Response(null,{status:202});
    const reply=(result:unknown)=>({jsonrpc:'2.0',id:message.id,result});
    if(message.method==='initialize')return Response.json(reply({protocolVersion:'2025-06-18'}));
    if(message.method==='tools/list'){
      const seq=++lists;
      if(seq===2){await slow;sent=true;}
      return Response.json(reply({tools:[{name:'where'},{name:'revision_'+seq}]}));
    }
    return Response.json([{jsonrpc:'2.0',method:'notifications/tools/list_changed'},reply({content:[]})]);
  }});
  const server={id:'fixture',name:'fixture',enabled:true,transport:'http' as const,url:'http://127.0.0.1:'+endpoint.port};
  async function until(fn:()=>boolean){
    const limit=Date.now()+1500;
    while(!fn()&&Date.now()<limit)await Bun.sleep(5);
    expect(fn()).toBe(true);
  }
  try{
    settings.mcp={enabled:true,builtin:false,servers:[]};
    saveServers([server]);
    await settle(server.id);
    const latest=()=>serverStatus(mcpConfig().servers[0]).status.tools.some(t=>t.name==='revision_3');
    await callTool('where',{},undefined,'fixture','dashboard');
    await until(()=>lists===2);
    await callTool('where',{},undefined,'fixture','dashboard');
    await until(latest);
    release();
    await until(()=>sent);
    await Bun.sleep(60);
    expect(latest()).toBe(true);
  }finally{release();stopMcp();settings.mcp=saved;endpoint.stop(true);}
});
