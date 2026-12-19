import {expect,test} from 'bun:test';
import {verifyProviderPayload} from '../scripts/provider-payload-contract';
import {providerRequest} from '../backend/providers/payload';

test('scripted provider payloads preserve content, reasoning, tool choices and errors',()=>{
  const count=verifyProviderPayload((input,out)=>{
    const req=JSON.parse(input.toString());
    let reply;
    try{reply={payload:providerRequest(req)};}
    catch(e){
      const message=(e as Error).message;
      reply={error:message.includes('arguments')?'arguments':message.includes('response_format')?'format':'block'};
    }
    return out.write(JSON.stringify(reply));
  });
  expect(count).toBe(48);
});

test('rejects native replies with the wrong model, missing messages or excessive output',()=>{
  const req={kind:'workbuddy' as const,model:'global:a',chat:{messages:[]},maxOutput:42};
  const base={model:'a',messages:[],stream:true};
  for(const patch of [{model:'b'},{stream:false},{messages:null},{max_tokens:43}]){
    expect(()=>providerRequest(req,(_,out)=>out.write(JSON.stringify({payload:{...base,...patch}})))).toThrow('Invalid native');
  }
});
