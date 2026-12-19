import {expect,test} from 'bun:test';
import {verifyZaiRequests} from '../scripts/zai-request-contract';
import {requestBody} from '../backend/providers/zai/request';

test('desktop request adapter preserves both Z.ai protocols, caps and guidance',()=>{
  let retries=0;
  const count=verifyZaiRequests((input,out)=>{
    const {kind,model,chat}=JSON.parse(input.toString());
    expect(kind).toBe('zai');
    let payload;
    try{
      const {native,source,checks,cap,harness,policy}=chat;
      const body=requestBody(native?checks:source,model,cap,harness,policy,native?source:undefined);
      payload={body};
    }catch(error){payload={invalid:(error as Error).message};}
    const bytes=Buffer.from(JSON.stringify({payload}));
    if(bytes.length>out.length){retries++;return -bytes.length;}
    return bytes.copy(out);
  });
  expect(count).toBe(264);
  expect(retries).toBeGreaterThan(0);
});

test('rejects native responses that leak account selectors or exceed the cap',()=>{
  const chat={messages:[{role:'user',content:'hello'}]};
  const valid=requestBody(chat,'fixture',300,false,{});
  for(const invalid of [{account:'x'},{account_id:'x'},{max_tokens:301},{system:[]},{stream:false}]){
    const body={...valid,...invalid};
    expect(()=>requestBody(chat,'fixture',300,false,{},undefined,(_,out)=>
      out.write(JSON.stringify({payload:{body}})))).toThrow('Invalid native');
  }
});
