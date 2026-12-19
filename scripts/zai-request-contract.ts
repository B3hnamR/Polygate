import {strict as assert} from 'node:assert';
import {bootstrapSystem,requestBody} from '../backend/providers/zai/request';
import {EXECUTION_PACING,type Glm54ReasoningPolicy} from '../backend/providers/zai/reasoning';
import type {ProviderBridge} from '../backend/providers/native-transform';

const model='fixture-model';
const messages=[{role:'user',content:'Hello 世界'}];
const tools=[{type:'function',function:{name:'weather'}}];
const policies:Glm54ReasoningPolicy[]=[
  {},
  {enabled:true,maxEffort:'high',thinkingHistory:'clear',executionPacing:true},
  {enabled:true,maxEffort:'max',thinkingHistory:'preserve',discussBeforeDiverging:true},
  {enabled:true,maxEffort:'low',thinkingHistory:'follow_client',executionPacing:true,discussBeforeDiverging:true},
];

function result(chat:object,native:unknown,harness:boolean,policy:Glm54ReasoningPolicy,bridge?:ProviderBridge){
  try{
    return {body:JSON.parse(JSON.stringify(requestBody(chat,model,8192,harness,policy,native,bridge)))};
  }catch(e){return {error:(e as Error).message};}
}

export function verifyZaiRequests(bridge:ProviderBridge){
  let count=0;
  for(const policy of policies)for(const harness of [true,false]){
    const compare=(chat:object,native?:unknown)=>{
      const expected=result(chat,native,harness,policy);
      const actual=result(chat,native,harness,policy,bridge);
      assert.deepEqual(actual,expected);
      count++;
    };
    for(const override of [
      {},{max_completion_tokens:12345,stop:'end',temperature:0,top_p:0.25,metadata:{tag:'sample'}},
      {max_tokens:0},{max_tokens:2.5},{n:2},{logprobs:true},{top_logprobs:0},{response_format:{}},
      {tools},{tools,tool_choice:'none'},{tools,tool_choice:'required',parallel_tool_calls:false},
      {tools,tool_choice:{function:{name:'weather'}}},{tools:[{type:'unsupported'}]},
      {messages:[{role:'tool',tool_call_id:'abc',content:'done'}],tool_choice:'none'},
      {messages:[{role:'system',content:EXECUTION_PACING},...messages]},
      {reasoning:{enabled:false}},{reasoningEffort:' ultra '},{output_config:{effort:'light'}},
      {thinking:{clear_thinking:true}},{thinking:{clear_thinking:'bad'}},{reasoning_effort:'invalid'},
    ])compare({messages,...override});
    for(const override of [
      {},{system:'follow caller instructions'},{system:bootstrapSystem('original')},
      {system:[{type:'image'}]},{tools:[{name:'example'}],tool_choice:{type:'none'}},
      {tools:[{name:'example'}]},{max_tokens:1024,thinking:{type:'enabled',budget_tokens:500}},
      {output_config:{effort:'max',other:true},thinking:{clear_thinking:false,type:'enabled'}},
      {enable_thinking:false},{reasoning_effort:'off'},{reasoning_effort:'low'},
    ])compare({messages},{messages,account:'fixture',account_id:'removed',...override});
    compare({messages,n:2},{messages});
  }
  return count;
}
