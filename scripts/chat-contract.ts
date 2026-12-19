import {strict as assert} from 'node:assert';
import {chatPayload,type ChatEncoder} from '../backend/providers/openai/payload';
import {referenceLimit} from '../backend/providers/openai/policy';

export function verifyChat(encode:ChatEncoder,limit:typeof referenceLimit){
  const messages=[{role:'user',content:'模型 🌐\n"quoted"'}];
  const options={tools:[{type:'function',function:{name:'example',parameters:{type:'object'}}}],
    stream_options:{include_usage:true},extra:{model:'nested',stream:false},temperature:0.125};
  for(const model of ['upstream','模型/"β"']){
    for(const body of [{},{messages},{model:'alias',stream:false,messages,...options},
      {stream:true,messages,max_completion_tokens:2048},{messages,metadata:{long:'🌐'.repeat(16384)}}]){
      assert.equal(chatPayload(model,body,encode),chatPayload(model,body));
    }
  }
  for(const requested of [0,64,255,256,257,4096,8192,8193,32000,65536]){
    for(const ceiling of [0,16,128,256,2048,8192,16384,65536]){
      for(const retry of [0,1]){
        assert.equal(limit(requested,ceiling,retry),referenceLimit(requested,ceiling,retry));
      }
    }
  }
}
