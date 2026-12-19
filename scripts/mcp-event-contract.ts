import {strict as assert} from 'node:assert';
import {decodeEvent} from '../backend/mcp/events';
import type {ProviderBridge} from '../backend/providers/native-transform';

export function verifyMcpEvents(bridge:ProviderBridge){
  let count=0;
  for(const newline of ['\n','\r\n'])for(const lines of [
    ['event: endpoint','data: /mcp?session=fixture'],
    [': ignored','data: one','data:  two','data:three'],
    ['event: blank','event: message','data: {"value":"🌊"}'],
    ['id: 20','retry: 100','data:','data: tail'],
    ['event:  endpoint ','data:    '],[': heartbeat'],[''],
  ]){
    const block=lines.join(newline);
    assert.deepEqual(decodeEvent(block,bridge),decodeEvent(block));
    count++;
  }
  return count;
}
