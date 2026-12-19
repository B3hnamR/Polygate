import {strict as assert} from 'node:assert';
import {parseQwenModels} from '../backend/providers/qwenwork/catalog';
import manifest from '../backend/providers/qwenwork/catalog.json';
import {workbuddyModels} from '../backend/providers/workbuddy/catalog';
import type {CatalogBridge} from '../backend/providers/native-catalog';
import {GatewayError} from '../backend/queue';

function result(run:()=>unknown){
  try{return JSON.parse(JSON.stringify(run()));}
  catch(error){
    if(!(error instanceof GatewayError))throw error;
    return {error:error.message,status:error.status};
  }
}

export function verifyProviderCatalog(bridge:CatalogBridge){
  const qwen=[
    manifest.models,
    [{key:'glm-5.3'},{key:'qwen4-max'},{key:'glm-5.3',frontier:true,supports_tools:false}],
    [{key:'test',max_input_tokens:'2048',is_vl:true,price_factor:0.03,thinking_config:{effort:'medium'}}],
    [{key:'ignored',format:'bad'},{key:'new',i18n:{display_name:{en:'New 🌊'}}}],
    [{key:'a',enable:false},null,{key:'x',is_reasoning:false,format:'anthropic/messages'}],
    [{key:'a',max_output_tokens:128},{key:'a',max_output_tokens:256}],
    [{key:'a b'},{key:'x'.repeat(200)}],[],
    Array.from({length:300},(_,i)=>({key:'fixture-'+i})),
  ];
  for(const catalog of qwen){
    const read=(fn?:CatalogBridge)=>result(()=>parseQwenModels({catalog},fn));
    assert.deepEqual(read(bridge),read());
  }
  const buddy=[
    [{id:' one ',name:' Friendly ',maxInputTokens:128,supportsImages:true,onlyReasoning:true}],
    [{id:'a',supportsToolCall:true,contextWindow:{defaultLength:32},promo_label:'trial',paidVariantOf:'premium'}],
    [{id:'photo',imageGeneration:true},{id:'sound',modalities:{output:['audio']}},{id:'text'}],
    [{id:'x',tags:['Embedding']},{id:'x',disabled:true}],
    [{id:'x',modalities:{output:['image']}}],[{id:'x'},{id:'x'}],[{id:'bad id'}],
    [{id:'x'.repeat(195)}],[{id:'a',name:'n'.repeat(201),maxOutputTokens:-1}],[],
    Array.from({length:300},(_,i)=>({id:'fixture-'+i})),
  ];
  for(const region of ['cn','global'] as const)for(const rows of buddy){
    const read=(fn?:CatalogBridge)=>result(()=>workbuddyModels(rows,region,fn));
    assert.deepEqual(read(bridge),read());
  }
  return qwen.length+buddy.length*2;
}
