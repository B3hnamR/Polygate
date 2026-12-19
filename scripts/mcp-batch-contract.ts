import {strict as assert} from 'node:assert';
import {decodeRequests} from '../backend/mcp/decode';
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
  const inputs=cases.map(body=>Buffer.from(JSON.stringify(body)??'undefined'));
  inputs.push(...[
    '[', '[] true', '[null,]', '  [null,{"id":null}] ',
    '{"method":"ping","method":"tools/call","jsonrpc":"2.0","id":0}',
    '{"id":0,"id":null,"method":"tools/call","jsonrpc":"2.0"}',
    '{"method":"p\\u0069ng","jsonrpc":"2.0","id":"☃"}',
    '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"arguments":{"__proto__":5,"$serde_json::private::RawValue":"literal"}}}',
    '['+'null,'.repeat(101)+']',
  ].map(text=>Buffer.from(text)));
  inputs.push(Buffer.concat([Buffer.from('{"id":"'),Buffer.alloc(5000,255),Buffer.from('"}')]));
  for(const input of inputs)assert.deepEqual(decodeRequests(input,bridge),decodeRequests(input));
  return inputs.length;
}
