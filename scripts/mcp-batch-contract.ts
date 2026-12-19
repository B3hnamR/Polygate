import {strict as assert} from 'node:assert';
import {planBatch} from '../backend/mcp/batch';
import type {ProviderBridge} from '../backend/providers/native-transform';

export function verifyMcpBatches(bridge:ProviderBridge){
  const messages=[];
  for(const method of ['initialize','ping','tools/list','tools/call','other','',null,1]){
    for(const id of [null,undefined,0,'identifier']){
      for(const jsonrpc of ['2.0','1.0']){
        messages.push({method,jsonrpc,id,params:{arguments:{secret:'private-value'}}});
      }
    }
  }
  const cases=[...messages,null,undefined,10,'malformed',[],[null],messages,Array(100).fill(messages[0]),Array(101).fill(messages[0])];
  for(const body of cases)assert.deepEqual(planBatch(body,bridge),planBatch(body));
  return cases.length;
}
