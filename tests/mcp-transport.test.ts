import {expect,test} from 'bun:test';
import {configureInput,clearInput} from '../backend/native-parent';
import {mcpFetch} from '../backend/mcp/transport';
import {mcpSender} from '../backend/providers/native-transport';

test('desktop MCP forwards selected exits, session headers, events and shutdown without local replay',async()=>{
  const seen:any[]=[];
  const server=Bun.serve({hostname:'127.0.0.1',port:0,async fetch(req){
    const packet:any=await req.json();
    seen.push([req.headers.get('x-pg-input'),new URL(req.url).pathname,packet]);
    const headers={'x-pg-upstream':'1','mcp-session-id':'abc'};
    if(packet.mcp.method==='DELETE')return new Response(null,{status:204,headers});
    return new Response('data: ok\n\n',{headers});
  }});
  configureInput('127.0.0.1:'+server.port,'synthetic',true);
  try{
    const url='http://127.0.0.1:1/mcp';
    const signal=AbortSignal.timeout(3000);
    const headers={'mcp-session-id':'abc'};
    const body=JSON.stringify({jsonrpc:'2.0',id:1,method:'tools/list'});
    const response=await mcpFetch(url,{method:'POST',headers,body,signal},'direct');
    expect(response.headers.get('mcp-session-id')).toBe('abc');
    expect(response.headers.has('x-pg-upstream')).toBe(false);
    expect(await response.text()).toBe('data: ok\n\n');
    expect(seen[0]).toEqual(['synthetic','/_v2/compatible',{url,exit:{kind:'direct'},mcp:{method:'POST',headers,body}}]);
    const sender=mcpSender(url,'GET',headers)!;
    const proxy={kind:'proxy' as const,url:'http://127.0.0.1:2'};
    expect(await (await sender(proxy,signal)).text()).toBe('data: ok\n\n');
    expect(seen[1][2].exit).toEqual(proxy);
    expect(()=>sender({kind:'relay',url},signal)).toThrow('direct or proxy');
    expect((await mcpFetch(url,{method:'DELETE',signal,headers},'direct')).status).toBe(204);
    expect(seen[2][2].mcp).toEqual({method:'DELETE',headers});
    expect(seen.length).toBe(3);
  }finally{clearInput();server.stop(true);}
});
