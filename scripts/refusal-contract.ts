import {strict as assert} from 'node:assert';
import {compatibleError,type ErrorInspector,inspectRefusal,type RefusalClassifier} from '../backend/providers/openai/refusal';

const samples:[unknown,number][]=[
  ['max_tokens too large',0],
  ['max_tokens maximum is 16,384',16384],
  ['max_output_tokens maximum is 1,000,000',1000000],
  ['max_tokens not allowed',-1],
  ['max_tokens: 32000 > 8192',0],
  ['Invalid max_output_tokens: maximum value is 65536',65536],
  ['The model supports at most 16384 completion tokens',16384],
  ['MAX_COMPLETION_TOKENS must be less than or equal to 4096',4096],
  ['max_tokens maximum is 128',128],
  ['max_tokens too small',-1],
  ['max_tokens maximum is 0',-1],
  ['Unknown parameter max_tokens',-1],
  ['max_tokens is not supported',-1],
  ['max_tokens and input tokens exceed maximum context length',-1],
  ['messages: invalid role',-1],
  [{error:{param:'max_tokens',message:'Maximum allowed is 1024'}},1024],
  [{error:{param:'max_tokens',message:'too large',code:'unsupported_parameter'}},-1],
  [{error:'max_tokens too high'},0],
  [{error:{message:'unrelated'},request:{max_tokens:8192},usage:{completion_tokens:10}},-1],
  ['{"error":{"message":"max_tokens too large"',-1],
];

export function verifyRefusals(classify?:RefusalClassifier){
  for(const [sample,expected] of samples){
    const text=typeof sample==='string'?sample:JSON.stringify(sample);
    assert.equal(inspectRefusal(text,classify).ceiling,expected,text);
  }
}

export function verifyErrorEvidence(inspect:ErrorInspector){
  const cases:unknown[]=[
    ...samples.map(([value])=>value),
    {error:{param:'max_tokens',detail:'maximum is 8192',usage:{n:2}},usage:{n:1}},
    {error:{message:null,detail:'max_tokens too high',usage:{completion_tokens:2}},usage:null},
    {error:{message:0,detail:'max_tokens too high'},usage:{input_tokens:1}},
    {error:'max_tokens too large',request:{messages:['private']}},
    {error:null,message:'max_output_tokens too high',usage:null},
    {message:'max_tokens too high',code:'unsupported_parameter'},
    {error:{message:'unrelated',usage:{raw:'🌊'}}},
    '["max_tokens too large"]','"max_tokens too high"','{"error":"max_tokens too large"',
  ];
  for(const sample of cases){
    const text=typeof sample==='string'?sample:JSON.stringify(sample);
    const checked:ErrorInspector=(bytes,out)=>{
      const length=inspect(bytes,out);
      assert.ok(length>0&&length<=out.length);
      const data=JSON.parse(out.toString('utf8',0,length));
      assert.ok(Object.keys(data).every(key=>key==='ceiling'||key==='usage'));
      return length;
    };
    assert.deepEqual(compatibleError(text,checked),inspectRefusal(text),text);
  }
  return cases.length;
}
