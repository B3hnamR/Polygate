import {test,expect} from 'bun:test';
import {verifyMcpProtocol} from '../scripts/mcp-protocol-contract';
import {initialize,sessionRegistry} from '../backend/mcp/protocol';

test('MCP initialization keeps hub and scoped protocols separate and sessions key-bound',()=>{
  const sessions=sessionRegistry();
  expect(verifyMcpProtocol((input,out)=>{
    const req=JSON.parse(input.toString());
    const result=req.op==='session'?sessions(req.action,req.owner,req.id,req.now)
      :initialize(req.asked,req.scope,req.version);
    return out.write(JSON.stringify(result));
  })).toBe(15);
});

test('MCP session updates fail closed on mismatched IDs or missing initialization',()=>{
  const session=sessionRegistry((_,out)=>out.write('null'));
  expect(()=>session('open','fixture')).toThrow('Invalid native');
  expect(()=>initialize('','','fixture',(_,out)=>out.write('{}'))).toThrow('Invalid native');
  const stale=sessionRegistry((_,out)=>out.write('"aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa"'));
  expect(()=>stale('touch','owner','wrong')).toThrow('Invalid native');
});
