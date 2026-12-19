import {test,expect} from 'bun:test';
import {verifyMcpBatches} from '../scripts/mcp-batch-contract';
import {planBatch,referenceBatch} from '../backend/mcp/batch';

test('batch planning excludes IDs and arguments and preserves limits and notifications',()=>{
  let calls=0;
  expect(verifyMcpBatches((input,out)=>{
    calls++;
    expect(input.toString()).not.toContain('private-value');
    expect(input.toString()).not.toContain('identifier');
    const {batch,count,rows}=JSON.parse(input.toString());
    return out.write(JSON.stringify(referenceBatch(batch,count,rows)));
  })).toBe(73);
  expect(calls).toBe(73);
});

test('native planner cannot promote a notification or change the requested operation',()=>{
  for(const body of [{jsonrpc:'2.0',method:'tools/call'},{jsonrpc:'2.0',id:1,method:'ping'}]){
    expect(()=>planBatch(body,(_,out)=>out.write('{"actions":["tools/call"]}'))).toThrow('Invalid native');
  }
});
