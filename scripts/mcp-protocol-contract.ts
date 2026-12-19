import {strict as assert} from 'node:assert';
import {initialize,PROTOCOLS,sessionRegistry} from '../backend/mcp/protocol';
import type {ProviderBridge} from '../backend/providers/native-transform';

export function verifyMcpProtocol(bridge?:ProviderBridge){
  let count=0;
  for(const scope of ['','polygate','fixture'])for(const asked of [...PROTOCOLS,'unknown','']){
    const result=initialize(asked,scope,'example',bridge);
    assert.deepEqual(result,initialize(asked,scope,'example'));
    count++;
  }
  const session=sessionRegistry(bridge);
  const a=session('open','first')!;
  const b=session('open','second')!;
  assert.notEqual(a,b);
  assert.equal(session('touch','second',a),null);
  assert.equal(session('close','second',a),null);
  assert.equal(session('touch','first',a),a);
  assert.equal(session('close','first',a),a);
  assert.equal(session('touch','first',a),null);
  assert.equal(session('close','second',b),b);
  return count;
}
