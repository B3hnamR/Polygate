import {test,expect} from 'bun:test';
import {referenceCapabilities,signals} from '../backend/routing/capabilities';
import type {Model} from '../backend/types';

const prior={context:4096,output:512,reasoning:true} as Model;

test('provider facts select values without copying raw metadata or identity',()=>{
  const flags=signals('private-code-thinking-70B-mini',{
    name:'private display name',description:'private',context_length:'8192',maxOutput:2048,
    architecture:{input_modalities:['text','image/png']},tool_call:false,
  },{maxOutput:1024,context:4000,images:false},prior);
  expect(JSON.stringify(flags)).not.toContain('private');
  expect(referenceCapabilities('free',flags)).toEqual({
    score:79,priority:100,context:8192,output:1024,images:true,tools:false,reasoning:true,
  });
});

test('missing image support stays unknown while an explicit text-only list clears support',()=>{
  const unknown=signals('small',{context_length:-1,maxOutput:Infinity},undefined,prior);
  expect(referenceCapabilities('kilo',unknown)).toEqual({
    score:50,priority:150,context:4096,output:512,tools:true,reasoning:true,
  });
  const explicit=signals('small',{input_modalities:['text']},{images:true});
  expect(referenceCapabilities('openai',explicit).images).toBe(false);
});

test('authoritative reasoning flags and the smaller learned ceiling survive refresh',()=>{
  const input=signals('plain',{maxOutput:2048},undefined,{...prior,learnedOutput:256});
  for(const kind of ['workbuddy','qwenwork'] as const){
    expect(referenceCapabilities(kind,input)).toMatchObject({reasoning:false,output:256});
  }
  expect(referenceCapabilities('zai',input).reasoning).toBe(true);
});

test('compatible aliases take precedence over history and respect learned limits',()=>{
  const flags=signals('private',{
    context_window:'8192',top_provider:{context_length:32768,max_completion_tokens:4096},
    supported_parameters:['reasoning_effort','private-option'],
  },undefined,{...prior,learnedOutput:2048},'openai');
  expect(JSON.stringify(flags)).not.toContain('private');
  expect(referenceCapabilities('openai',flags)).toMatchObject({
    context:8192,output:2048,reasoning:true,tools:false,
  });
  expect(referenceCapabilities('kilo',flags)).toMatchObject({context:4096,output:512,tools:true});
});

test('explicit compatible capabilities win over alternate fields and parameter hints',()=>{
  const fields={context_length:32768,context_window:512,maxOutput:2048,max_output_tokens:1024,
    reasoning:false,tool_call:true,supported_parameters:['reasoning']};
  const features=signals('example',fields,undefined,undefined,'openai');
  expect(referenceCapabilities('openai',features)).toMatchObject({
    context:32768,output:2048,reasoning:false,tools:true,
  });
});

test('compatible parameter and token hints are recognized without existing history',()=>{
  const fields={max_output_tokens:'-1',max_completion_tokens:'4096',
    supported_parameters:['tools','reasoning'],top_provider:{context_length:65536}};
  const features=signals('example',fields,undefined,undefined,'openai');
  expect(referenceCapabilities('openai',features)).toMatchObject({
    context:65536,output:4096,reasoning:true,tools:true,
  });
});
