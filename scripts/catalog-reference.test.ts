import {test,expect} from 'bun:test';
import {signals,referenceCapabilities} from '../backend/routing/capabilities';
import type {Model} from '../backend/types';

test('export anonymous catalog decisions for the Rust comparison',async()=>{
  const cases=[];
  for(const kind of ['free','openai','opencode','kilo','zai','deepai','workbuddy','qwenwork','freebuff'] as const){
    for(const id of ['plain','code-thinking-70B','glm-mini','flash-8b']){
      for(const advertised of [0,8192]){
        for(const learnedOutput of [0,1024]){
          for(const facts of [undefined,{context:16384,maxOutput:2048,reasoning:true,images:true}]){
            for(const input of [undefined,['text'],['image/png']]){
              const prior={context:2048,output:512,reasoning:true,learnedOutput} as Model;
              const features=signals(id,{context_length:advertised,maxOutput:advertised,
                tool_call:!learnedOutput,input_modalities:input},facts,prior);
              const expected=referenceCapabilities(kind,features);
              if(learnedOutput)expect(expected.output).toBeLessThanOrEqual(learnedOutput);
              cases.push({kind,features,expected});
            }
          }
        }
      }
    }
  }
  expect(cases).toHaveLength(864);
  if(process.env.PG_PARITY_DIR)
    await Bun.write(process.env.PG_PARITY_DIR+'/catalog.json',JSON.stringify(cases));
});
