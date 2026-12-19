import {test,expect} from 'bun:test';
import {verifyMcpBatches} from '../scripts/mcp-batch-contract';
import {decodeRequests} from '../backend/mcp/decode';

test('desktop RPC adapter handles raw requests, invalid UTF-8 and expansion',()=>{
  let retries=0;
  expect(verifyMcpBatches((input,out)=>{
    const bytes=Buffer.from(JSON.stringify(decodeRequests(input)));
    if(bytes.length>out.length){retries++;return -bytes.length;}
    return bytes.copy(out);
  })).toBe(83);
  expect(retries).toBe(1);
});

test('native planner cannot promote a notification or change the requested operation',()=>{
  for(const m of [{jsonrpc:'2.0',method:'tools/call'},{jsonrpc:'2.0',id:1,method:'ping'}]){
    expect(()=>decodeRequests(Buffer.from(JSON.stringify(m)),(_,out)=>
      out.write(JSON.stringify([false,[['tools/call',m]]])))).toThrow('Invalid native');
  }
});

test('decoder rejects oversize bodies before native entry and drops notifications in order',()=>{
  expect(()=>decodeRequests(Buffer.alloc(4194305),()=>{throw Error('entered');})).toThrow('4 MiB');
  const ping={jsonrpc:'2.0',id:0,method:'ping'} as const;
  const body=[null,ping,{...ping,id:null},{id:1},ping];
  expect(decodeRequests(Buffer.from(JSON.stringify(body)))).toEqual([true,[
    ['ping',ping],['invalid',{id:1}],['ping',ping],
  ]]);
});
