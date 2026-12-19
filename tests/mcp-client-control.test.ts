import {test,expect} from 'bun:test';
import {control} from '../backend/mcp/control';
import {verifyMcpClient} from '../scripts/mcp-client-contract';
import {McpClient} from '../backend/mcp/client';
import type {Channel} from '../backend/mcp/channels';
import type {Msg} from '../backend/mcp/types';

test('control contract compares replies without forwarding tool arguments',()=>{
  expect(verifyMcpClient((input,out)=>out.write(JSON.stringify(control(JSON.parse(input.toString()).command))))).toBe(31);
});

test('a repeated cursor stops pagination and closed clients ignore late messages',async()=>{
  let refresh=0;
  const sent:Msg[]=[];
  const channel:Channel={
    async open(){},close(){},
    async send(msg){
      sent.push(msg);
      if(msg.method==='tools/list')channel.onMessage?.({jsonrpc:'2.0',id:msg.id,result:{tools:[],nextCursor:'same'}});
    }
  };
  const client=new McpClient(channel,()=>refresh++,()=>{});
  await expect(client.listTools(500)).rejects.toThrow('repeated');
  expect(sent.length).toBe(2);
  client.close();
  channel.onMessage?.({jsonrpc:'2.0',method:'notifications/tools/list_changed'});
  expect(refresh).toBe(0);
});

test('closing during the final tools response cannot return a ready client',async()=>{
  const channel:Channel={
    async open(){},close(){},
    async send(msg){
      channel.onMessage?.({jsonrpc:'2.0',id:msg.id,result:{tools:[]}});
      channel.onClose?.('lost');
    }
  };
  const client=new McpClient(channel,()=>{},()=>{});
  await expect(client.listTools(500)).rejects.toThrow('Disconnected');
  expect(client.closed).toBe(true);
});

test('native control sees method metadata only and answers ping with the original id',()=>{
  const sent:Msg[]=[];
  const channel:Channel={async open(){},close(){},async send(msg){sent.push(msg);}};
  const client=new McpClient(channel,()=>{},()=>{},(input,out)=>{
    const req=JSON.parse(input.toString());
    expect(req).toEqual({op:'client',command:{kind:'incoming',method:'ping',identified:true}});
    return out.write(JSON.stringify({action:'reply',result:{}}));
  });
  channel.onMessage?.({jsonrpc:'2.0',method:'ping',id:'opaque',params:{private:'private'}});
  expect(sent).toEqual([{jsonrpc:'2.0',id:'opaque',result:{}}]);
  client.close();
});
