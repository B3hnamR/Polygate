import {expect,test} from 'bun:test';
import {chatToResponsesPayload} from '../backend/providers/deepai/request';
import {verifyDeepaiRequests} from '../scripts/deepai-request-contract';

test('DeepAI Responses request bridge keeps instructions, tools and output precedence',()=>{
  expect(verifyDeepaiRequests((bytes,out)=>{
    const {chat,model,kind}=JSON.parse(bytes.toString());
    expect(kind).toBe('deepai');
    return out.write(JSON.stringify({payload:chatToResponsesPayload(chat,model)}));
  })).toBe(26);
});

test('native DeepAI reply cannot enable storage or substitute a model',()=>{
  for(const patch of [{store:true},{input:null},{model:'other'},{stream:false}]){
    const payload={store:false,input:[],model:'example',stream:true,...patch};
    expect(()=>chatToResponsesPayload({},'example',(_,out)=>out.write(JSON.stringify({payload})))).toThrow('Invalid native');
  }
});
